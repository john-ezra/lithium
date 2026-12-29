//! The dialogs that show over everything, one at a time, each with the keys while it shows. A dialog keeps what it
//! shows. It reads what it needs of the screen around it, and talks to the daemon, through [`DialogSurroundings`], and
//! hands back as [`DialogOutcome`] whatever it wants done to the screen.

use crate::accounts::Accounts;
use crate::actions::Actions;
use crate::agents::{Agents, Lineage};
use crate::branches::BranchPicker;
use crate::chooser::Chooser;
use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog::Layer;
use crate::feature::{Context, Feature};
use crate::fork::Fork;
use crate::help::Help;
use crate::issues::Issues;
use crate::keys_line::KeysLine;
use crate::large::{self, Large};
use crate::list::List;
use crate::machines_page::MachinesPage;
use crate::private_prompt::PrivateDialog;
use crate::projects::ProjectPicker;
use crate::proxies::Proxies;
use crate::rewind::Rewind;
use crate::schedules::Schedules;
use crate::search::Search;
use crate::settings::{Act, Apart, Section, Settings, SettingsValues};
use crate::setup::SetupPage;
use crate::thread_edit::ThreadEdit;
use crate::tray::DraftImages;
use crate::usage::Usage;
use crate::welcome::Welcome;
use crate::writer::WriterPage;
use lithium_client::daemons::{Daemons, WriterOffer};
use lithium_client::data::{ItemId, SendId, Thread};
use lithium_client::keys::{Command, DialogKind, Hint, Keys};
use lithium_client::link::Disconnected;
use lithium_client::machine::{Machine, ProjectAt, ThreadAt};
use opentui::input::KeyEvent;
use opentui::prelude::*;
use std::cell::Ref;
use std::rc::Rc;
use std::sync::Arc;

/// A dialog opened with something to show, as another feature asks: read only by the dialog it names.
pub enum DialogOpen {
    Chooser(Command, Option<ThreadAt>),
    FirstPermissions,
    /// At the section.
    Settings(Section),
    /// Settings, at adding the project to another machine.
    AddProject(ProjectAt),
    Private(ThreadAt, SendId),
    Large(large::Set, Option<DraftImages>),
}

impl DialogOpen {
    pub fn kind(&self) -> DialogKind {
        match self {
            Self::Chooser(..) | Self::FirstPermissions => DialogKind::Chooser,
            Self::Settings(_) | Self::AddProject(_) => DialogKind::Settings,
            Self::Private(..) => DialogKind::Private,
            Self::Large(..) => DialogKind::Large,
        }
    }
}

pub trait Dialog: Feature {
    fn view(&self) -> &View;

    /// Where the keys view says the keys are while this has them, and the dialog's own.
    fn keys(&self) -> (&'static str, Vec<Hint>);

    fn has_input(&self) -> bool {
        false
    }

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

    fn hide(&mut self) {
        self.view().visible(false);
    }

    /// Once put away, after [`Dialog::hide`]: whatever it was waiting on and no longer will is let go.
    fn hidden(&mut self, _app: &App, _around: &mut dyn DialogSurroundings) {}

    /// Once the palette or the keys view that went over it goes.
    fn shown_again(&mut self, _app: &App) {}

    /// `back` is the key of [`Dialog::opened_by`].
    fn key(&mut self, app: &App, key: &KeyEvent, back: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome;

    fn point(&mut self, app: &App, row: RowClick) -> Option<PointerAction>;

    fn paste(&mut self, _app: &App, _text: &str, _: &mut dyn DialogSurroundings) -> DialogOutcome {
        DialogOutcome::Passed
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings);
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
    fn start_waits(&self, app: &App) -> Option<String>;
    /// Named only where there are several machines.
    fn machine_named(&self, app: &App, machine: Machine) -> Option<String>;
    fn list(&self) -> &List;
    fn thread(&self) -> Option<Arc<Thread>>;
    /// The page's folder, its agent, and the project of the thread shown.
    fn here(&self) -> (String, Option<String>, Option<ProjectAt>);
    /// The project the new thread shown is in.
    fn new_project(&self) -> Option<ProjectAt>;
    fn home(&self) -> Option<&str>;
    /// The title of the thread shown, and the agents related to it.
    fn agents(&self) -> Option<(String, Lineage)>;
    /// The writer the daemon uses, and those it offers.
    fn writer(&self, machine: Machine) -> Option<WriterOffer>;
    fn held(&self, app: &App, on: Machine) -> SettingsValues;
    fn bindings(&self) -> Ref<'_, Keys>;
    /// Of the machine of that name.
    fn disconnected(&self, name: &str) -> Option<Disconnected>;
    /// Rewinds the thread to before the message; the message's words go back in the box once it shows it rewound.
    fn rewind(&mut self, thread: ThreadAt, message: ItemId, files: bool, prompt: String);
}

/// What the screen does once a dialog has taken a key or an answer.
pub enum DialogOutcome {
    /// The key is not the dialog's.
    Passed,
    /// The dialog took it, and is drawn again where it still shows.
    Took,
    /// The dialog goes, and what it covered shows again.
    Close,
    /// Back to Settings, which opened the dialog, which then says this.
    Settings(Option<&'static str>),
    SwitchMachine,
    /// Back to the projects list, which opened Settings.
    List,
    /// A new thread in the folder, with this in its box.
    New {
        machine: Machine,
        folder: String,
        text: Option<String>,
    },
    /// The dialog goes, and the command runs where it was opened.
    Run(Command),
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
    pub proxies: Proxies,
    pub welcome: Welcome,
    pub usage: Usage,
    goal: ThreadEdit,
    rename: ThreadEdit,
    pub rewind: Rewind,
    pub fork: Fork,
    pub search: Search,
    pub issues: Issues,
    pub schedules: Schedules,
    pub writer: WriterPage,
    pub setup: SetupPage,
    pub machines: MachinesPage,
    pub settings: Settings,
    pub help: Help,
    private: PrivateDialog,
    pub large: Large,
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
        let proxies = mounted(layer, Proxies::new(app, room, named(), clicks, offers.clone()));
        let welcome = mounted(layer, Welcome::new(app, room, named(), clicks));
        let usage = mounted(layer, Usage::new(app, room, named(), clicks));
        let goal = mounted(layer, ThreadEdit::new(app, room, named(), clicks, Command::Goal));
        let rename = mounted(layer, ThreadEdit::new(app, room, named(), clicks, Command::Rename));
        let schedules = mounted(layer, Schedules::new(app, room, named(), clicks));
        let writer = mounted(layer, WriterPage::new(app, room, named(), clicks, offers.clone(), models.clone()));
        let setup = mounted(layer, SetupPage::new(app, room, named(), clicks));
        let machines = mounted(layer, MachinesPage::new(app, room, named(), clicks));
        let settings = mounted(layer, Settings::new(app, room, named(), clicks));
        layer.add(&settings.navigation.view);
        let help = mounted(layer, Help::new(app, room, named(), clicks));
        layer.add(&help.navigation.view);
        let private = mounted(layer, PrivateDialog::new(app, room, named()));
        let large = mounted(layer, Large::new(app, room, named(), clicks));
        Self {
            chooser,
            branches,
            projects,
            agents,
            actions,
            accounts,
            proxies,
            welcome,
            usage,
            goal,
            rename,
            rewind,
            fork,
            search,
            issues,
            schedules,
            writer,
            setup,
            machines,
            settings,
            help,
            private,
            large,
        }
    }

    /// The dialog `open` names takes what it is to show, once it covers the page.
    pub fn open(&mut self, app: &App, open: DialogOpen, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        match open {
            DialogOpen::Chooser(command, thread) => self.chooser.open(app, command, thread, false, around),
            DialogOpen::FirstPermissions => self.chooser.open(app, Command::Mode, None, true, around),
            DialogOpen::Settings(section) => {
                let chosen = self.settings.enter(section);
                self.settings.chose(chosen)
            }
            DialogOpen::AddProject(project) => {
                self.settings.open_adding(app, project, around);
                DialogOutcome::Took
            }
            DialogOpen::Large(set, draft) => self.large.open(set, draft),
            DialogOpen::Private(thread, id) => self.private.open(thread, id),
        }
    }

    /// The editors that return to Settings share its frame. The same views reached directly stand alone.
    pub fn settings_section(&self, kind: DialogKind, under_search: Option<DialogKind>) -> Option<Section> {
        match kind {
            DialogKind::Machines if self.machines.opened_from_settings() => {
                Some(if self.settings.connection().is_some() { Section::Connection } else { Section::Environments })
            }
            DialogKind::Issues if self.issues.shows_key() => Some(Section::SourceControl),
            DialogKind::Keys if under_search == Some(DialogKind::Settings) => Some(Section::Keybindings),
            DialogKind::Schedules => Some(Section::ScheduledTasks),
            DialogKind::Writer | DialogKind::Accounts | DialogKind::Proxies => Some(Section::Providers),
            DialogKind::Setup => Some(Section::Projects),
            DialogKind::Chooser if self.chooser.in_project() => Some(Section::Projects),
            _ => None,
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
            DialogKind::Proxies => &self.proxies,
            DialogKind::Welcome => &self.welcome,
            DialogKind::Usage => &self.usage,
            DialogKind::Goal => &self.goal,
            DialogKind::Rename => &self.rename,
            DialogKind::Schedules => &self.schedules,
            DialogKind::Writer => &self.writer,
            DialogKind::Setup => &self.setup,
            DialogKind::Machines => &self.machines,
            DialogKind::Settings => &self.settings,
            DialogKind::Help => &self.help,
            DialogKind::Large => &self.large,
            DialogKind::Private => &self.private,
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
            DialogKind::Proxies => &mut self.proxies,
            DialogKind::Welcome => &mut self.welcome,
            DialogKind::Usage => &mut self.usage,
            DialogKind::Goal => &mut self.goal,
            DialogKind::Rename => &mut self.rename,
            DialogKind::Schedules => &mut self.schedules,
            DialogKind::Writer => &mut self.writer,
            DialogKind::Setup => &mut self.setup,
            DialogKind::Machines => &mut self.machines,
            DialogKind::Settings => &mut self.settings,
            DialogKind::Help => &mut self.help,
            DialogKind::Large => &mut self.large,
            DialogKind::Private => &mut self.private,
        }
    }
}
