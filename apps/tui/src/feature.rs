//! Each command belongs to one feature, which its row in [`crate::keys::COMMANDS`] names. The feature says whether the
//! command can run, the word its key is named by and its title, and what running it does, and it hears the answers to
//! what it asked of a daemon. It acts through a [`Context`] lent to it for one call: [`Model`], and the context's
//! sending and asking, face the daemons and name nothing of the terminal, so that they can become the client library's
//! own surface; what the feature wants of the shell around it is queued as an [`Ask`], which the shell carries out once
//! the feature has returned, since the feature is held while it runs.
//!
//! A command runs in the feature where the keys are, but an answer goes back to the feature that asked, wherever the
//! keys have gone since: the shell files each asking under the feature it lent the context to. Dialogs and panes act
//! through a context too, as they take keys and clicks.

use crate::confirm::Confirm;
use crate::dialogs::{DialogKind, DialogOpen};
use crate::keys::{Command, entry_of};
use crate::links::Target;
use crate::panes::Companion;
use lithium_client::daemons::{DaemonOffer, Daemons, MachinesListed, Ticket};
use lithium_client::data::{
    Action, BranchList, CommandList, GitStanding, ItemId, ModelList, OrganizeAction, Project, Selection, SendId,
    Thread, ThreadId,
};
use lithium_client::group::GroupKey;
use lithium_client::link::Outage;
use lithium_client::machine::{FolderAt, Machine, ProjectAt, ThreadAt};
use lithium_client::response::Response;
use lithium_client::unsent::{Draft, DraftOf, Unsent};
use opentui::prelude::{App, Color, Theme};
use std::sync::Arc;

/// What a view of what the machine's daemon has says of it while the link is down.
pub fn down_word(daemons: &Daemons, machine: Machine) -> Option<(&'static str, Tone)> {
    Some(match daemons.down(machine)?.outage {
        _ if daemons.updating(machine) => ("updating", Tone::News),
        Outage::Newer if machine == Machine::HERE => ("reopening", Tone::News),
        Outage::Older | Outage::Newer => ("needs update", Tone::Wanting),
        Outage::Untried | Outage::Retrying => ("reconnecting", Tone::Fault),
        Outage::Refused => ("disconnected", Tone::Fault),
    })
}

/// How what is said is meant, which its color shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    News,
    /// Something is the user's to do.
    Wanting,
    Fault,
}

impl Tone {
    pub fn color(self, theme: &Theme) -> Color {
        match self {
            Self::News => theme.muted,
            Self::Wanting => theme.warning,
            Self::Fault => theme.error,
        }
    }
}

/// What parts this machine from one whose Lithium speaks another protocol, and what brings the two level.
pub fn apart_said(name: &str, outage: Outage) -> Option<String> {
    match outage {
        Outage::Older => Some(format!("{name} is on an older Lithium. Update it to continue")),
        Outage::Newer => Some(format!("{name} is on a newer Lithium. Update this machine to continue")),
        Outage::Untried | Outage::Retrying | Outage::Refused => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    /// The layout of the page and its panes, which is the shell's own.
    Shell,
    /// The pane with the keys, where it lists the command, and else the page's conversation.
    Conversation,
    /// Asked wherever its commands are offered, and told by [`Model::has_keys`] whether it has the keys.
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

    /// What the palette calls the command.
    fn title(&self, _app: &App, command: Command, _model: &Model) -> &'static str {
        entry_of(command).title
    }

    fn run(&mut self, _app: &App, _command: Command, _cx: &mut dyn Context) {}

    /// An answer to what the feature asked under `ticket`, of the daemon on `machine`.
    fn heard(&mut self, _app: &App, _ticket: Ticket, _machine: Machine, _answer: Answer, _cx: &mut dyn Context) {}

    /// The user chose to go on with what the feature asked them to confirm.
    fn confirmed(&mut self, _app: &App, _cx: &mut dyn Context) {}

    /// Asked of every feature there is, whether or not it shows, each time the screen draws, so that it draws again what
    /// moved of what it draws from, however it moved and whatever else did. Nothing tells a feature what changed, and
    /// nothing decides for it whether anything did: what it compares is all it draws from, the screen's own state
    /// included (its machine, the page's thread, whether it has the keys), against what it last drew. Where it declines
    /// to draw, as while covered, it records nothing, so that it draws once it no longer declines. Says whether it drew.
    fn refresh(&mut self, _app: &App, _cx: &mut dyn Context) -> bool {
        false
    }
}

pub enum Answer {
    /// To a command whose answers are read.
    Response(Response),
    /// The link dropped before the daemon answered, or, of a request, before it answered again.
    Dropped,
}

/// What is known from the daemons, as the page stands.
#[derive(Clone, Copy)]
pub struct Model<'a> {
    daemons: &'a Daemons,
    on: Machine,
    shown: Option<ThreadAt>,
    has_keys: bool,
    alone: bool,
    /// Seconds since the Unix epoch.
    now: &'a dyn Fn() -> u64,
    standing: Standing,
}

/// How the screen stands besides the thread shown.
#[derive(Clone, Copy, Default)]
pub struct Standing {
    /// Whether the page's new thread is starting, holding its first message.
    pub starting: bool,
    /// What the projects list shows, where it has the keys.
    pub listed: Option<Listed>,
}

/// What the projects list shows, where it has the keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Listed {
    /// The projects and their threads, with the project whose row is chosen, if a project's is.
    Projects(Option<ProjectAt>),
    Archive,
}

impl<'a> Model<'a> {
    /// `on` is the machine of the thread the feature acts on: the page's, or that of the pane it shows in.
    pub fn new(
        daemons: &'a Daemons,
        on: Machine,
        shown: Option<ThreadAt>,
        has_keys: bool,
        alone: bool,
        now: &'a dyn Fn() -> u64,
    ) -> Self {
        Self { daemons, on, shown, has_keys, alone, now, standing: Standing::default() }
    }

    pub fn standing(self, standing: Standing) -> Self {
        Self { standing, ..self }
    }

    /// As asked of a feature acting on a thread on another machine than the page's.
    pub fn at(self, on: Machine) -> Self {
        Self { on, ..self }
    }

    /// An action in a side chat uses that thread's draft and choices while the page still shows its parent.
    pub fn for_thread(self, id: ThreadAt) -> Self {
        Self { on: id.machine, shown: Some(id), ..self }
    }

    /// As asked of a feature with the keys where they are.
    pub fn keyed(self, has_keys: bool) -> Self {
        Self { has_keys, ..self }
    }

    pub fn on(&self) -> Machine {
        self.on
    }

    /// The thread the page shows, if it shows one.
    pub fn shown(&self) -> Option<ThreadAt> {
        self.shown
    }

    /// Whether the page is of no project, as a thread without one is.
    pub fn alone(&self) -> bool {
        self.alone
    }

    /// Whether the feature asked has the keys, with nothing covering it.
    pub fn has_keys(&self) -> bool {
        self.has_keys
    }

    /// Seconds since the Unix epoch.
    pub fn now(&self) -> u64 {
        (self.now)()
    }

    /// Whether the page's new thread is starting, holding its first message.
    pub fn starting(&self) -> bool {
        self.standing.starting
    }

    pub fn listed(&self) -> Option<Listed> {
        self.standing.listed
    }

    /// Whether this client asked to remove the project, and the daemon has yet to answer.
    pub fn removing(&self, project: ProjectAt) -> bool {
        self.daemons.removing(project)
    }

    /// Whether the daemon of the page can be told of the thread shown.
    pub fn reachable(&self) -> bool {
        self.daemons.up(self.on) && self.shown.is_none_or(|id| self.daemons.follows(id))
    }

    pub fn up(&self, machine: Machine) -> bool {
        self.daemons.up(machine)
    }

    pub fn down_tone(&self, machine: Machine) -> Option<Tone> {
        down_word(self.daemons, machine).map(|(_, tone)| tone)
    }

    pub fn updating(&self, machine: Machine) -> bool {
        self.daemons.updating(machine)
    }

    /// What a view says of that daemon while the link to it is down.
    pub fn down(&self, machine: Machine) -> Option<&'static str> {
        down_word(self.daemons, machine).map(|(word, _)| word)
    }

    pub fn follows(&self, id: ThreadAt) -> bool {
        self.daemons.follows(id)
    }

    pub fn thread(&self, id: ThreadAt) -> Option<Arc<Thread>> {
        self.daemons.thread(id)
    }

    /// The threads of the unended tasks under the thread, on its machine.
    pub fn delegated(&self, id: ThreadAt) -> Vec<ThreadId> {
        self.daemons.delegated(id)
    }

    /// Whether the thread is being rewound, asked from here.
    pub fn rewinding(&self, id: ThreadAt) -> bool {
        self.daemons.rewinding(id)
    }

    /// Whether something sent to the thread has yet to show the daemon took it.
    pub fn unsettled(&self, id: ThreadAt) -> bool {
        self.daemons.unsettled(id)
    }

    /// Read from the copy the daemons are followed by.
    pub fn thread_shown(&self) -> Option<Arc<Thread>> {
        self.thread(self.shown?)
    }

    /// As the copy of the thread shown says; nothing where no thread shows.
    pub fn allows(&self, action: Action) -> bool {
        self.thread_shown().is_some_and(|thread| thread.allows(action))
    }

    /// What is typed and kept that no daemon has taken.
    pub fn unsent(&self) -> &'a Unsent {
        self.daemons.unsent()
    }

    /// Whose draft the page's box holds.
    pub fn page(&self) -> DraftOf {
        self.shown.map_or(DraftOf::New, DraftOf::Thread)
    }

    /// What the page's box holds, as the library has it.
    pub fn draft(&self) -> Arc<Draft> {
        self.unsent().draft(self.page())
    }

    /// What the daemon on the machine offers to run.
    pub fn offered(&self, machine: Machine) -> Option<DaemonOffer> {
        self.daemons.offered(machine)
    }

    pub fn needs_provider(&self) -> bool {
        if self.shown.is_some() || self.starting() || !self.reachable() || self.avoided().contains(&self.on) {
            return false;
        }
        let Some(offer) = self.offered(self.on) else { return false };
        // The built-in test agent has no provider. Leave an unknown explicit name to the daemon to explain.
        offer.agent_names.is_empty()
            && !offer.accounts.is_empty()
            && self.agent().is_none_or(|agent| offer.accounts.iter().any(|account| account.id == agent))
    }

    /// The agent the next message of the thread shown would run on, or the one the new thread would start on.
    pub fn agent(&self) -> Option<String> {
        match self.shown {
            Some(id) => self.daemons.agent(id),
            None => self.daemons.new_agent(self.on),
        }
    }

    /// What the agent offers in the folder, as last told; `None` until it has been asked for and told.
    pub fn commands(&self, at: &FolderAt, agent: &str) -> Option<&'a CommandList> {
        self.daemons.agent_commands(at, agent)
    }

    /// Where the new thread the page shows could run, with its folder on each machine; nothing for a thread.
    pub fn run_on(&self) -> Vec<FolderAt> {
        if self.shown.is_some() {
            return Vec::new();
        }
        self.daemons.run_on(self.on)
    }

    pub fn can_change_host(&self) -> bool {
        self.run_on().iter().any(|at| at.machine != self.on)
    }

    /// Where a thread without a project would start, as one can only once the page's new thread is not starting.
    pub fn starts_alone(&self) -> Option<Machine> {
        if self.standing.starting { None } else { self.daemons.starts_alone(self.on) }
    }

    /// The machine no new thread starts on unless the user picks it.
    pub fn avoided(&self) -> Vec<Machine> {
        self.daemons.avoided()
    }

    /// Whether the group has machines besides this one.
    pub fn several_machines(&self) -> bool {
        self.daemons.machines().several()
    }

    /// A controller with no peers needs a machine before it can offer a project.
    pub fn controller_setup(&self) -> Option<&MachinesListed> {
        self.daemons
            .machines_listed()
            .filter(|group| group.members.is_empty() && self.daemons.machines().is_controller(Machine::HERE))
    }

    /// The models the agent lists on the page's machine, once it has listed them.
    pub fn models(&self, agent: &str) -> Option<ModelList> {
        self.daemons.models().list(self.on, agent)
    }

    pub fn machine_name(&self, machine: Machine) -> String {
        self.daemons.machines().name(machine)
    }

    pub fn project(&self, at: ProjectAt) -> Option<Project> {
        self.daemons.project(at)
    }

    /// Whether any machine has a project to choose.
    pub fn any_project(&self) -> bool {
        self.daemons.any_project()
    }

    /// Whether the page shows a new thread that can start in a new worktree.
    pub fn offers_worktree(&self) -> bool {
        self.shown.is_none() && self.daemons.offers_worktree(self.on)
    }

    /// Where the folder on the page's machine stands in Git, as its daemon last said.
    pub fn head(&self, folder: &str) -> Option<GitStanding> {
        self.daemons.head(self.on, folder)
    }

    pub fn checkout_head(&self, at: &FolderAt) -> Option<GitStanding> {
        self.daemons.head(at.machine, &at.folder)
    }

    /// The branches of the folder on the page's machine.
    pub fn branches(&self, folder: &str) -> Option<BranchList> {
        self.daemons.branches(self.on, folder)
    }

    /// The branch the folder on the page's machine is moving to, by the name it shows by until the daemon answers.
    pub fn switching(&self, folder: &str) -> Option<String> {
        self.daemons.switching(self.on, folder)
    }

    /// The branch the new thread's worktree would start from.
    pub fn new_base(&self) -> Option<String> {
        self.daemons.new_base(self.on)
    }

    /// What the next message of the thread shown would run on, or what the new thread would.
    pub fn selection(&self) -> Option<Selection> {
        match self.shown {
            Some(id) => self.daemons.selection(id),
            None => self.daemons.new_selection(self.on),
        }
    }
}

/// What became of a key a feature was offered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Keyed {
    Took,
    /// The key goes on, and nothing the feature shows changed.
    Passed,
    /// The key goes on, though it changed what the feature shows, as a key a choosing does not use ends the choosing.
    Changed,
}

impl Keyed {
    pub fn of(took: bool) -> Self {
        if took { Self::Took } else { Self::Passed }
    }

    pub fn took(self) -> bool {
        self == Self::Took
    }

    /// Whether what the feature shows is drawn again.
    pub fn changed(self) -> bool {
        self != Self::Passed
    }
}

/// What a feature asks the user before it does what cannot be taken back.
pub struct Confirmation {
    pub question: String,
    /// What going on costs, under the question.
    pub says: &'static str,
    pub choice: Confirm,
}

/// What a feature wants of the shell, carried out in the order asked once the feature has returned.
pub enum Ask {
    Directive {
        thread: Option<ThreadAt>,
        command: Command,
        text: String,
        from_box: bool,
    },
    /// The feature asking goes from the screen: its dialog is put away, where it is the one showing, or its pane
    /// closes.
    Close,
    Cover(DialogKind),
    Providers(Machine),
    /// The page shows the thread, opening it.
    Open(ThreadAt),
    /// The page shows the thread, which the daemons hold a copy of.
    Show(ThreadAt),
    /// A link chosen: shown beside the thread, or with `elsewhere` in the user's editor or browser.
    Follow {
        target: Target,
        elsewhere: bool,
    },
    /// The thread goes on the page's message box as a reference to read, and the page takes the keys.
    Refer {
        thread: ThreadAt,
        title: String,
    },
    /// Said on the page, under its bar.
    Note(String),
    /// What the page's message box holds changed, as though typed: the conversation marks the message edited, the box's
    /// menu follows what it holds, and the panes show what goes with it.
    Typed,
    /// What next comes back under the ticket goes to the feature that asked: from the daemon on the machine, or, with
    /// none, from the group.
    Hear(Ticket, Option<Machine>),
    /// The page leaves the thread, where it still shows it, for `to` or, with none, a new thread in its project.
    Leave {
        thread: ThreadAt,
        to: Option<ThreadAt>,
    },
    /// Said of the thread: on the page where it shows, and else kept with its draft until it does.
    Tell(ThreadAt, String),
    /// The projects list asks the thread's daemon for the change and tells of the answer as it does of its own rows': for
    /// the thread whose conversation has the keys, on the page or in a side chat's pane.
    Organize(ThreadAt, OrganizeAction),
    /// What is kept for a thread deleted, named by the message that started it, goes: its saved panes.
    Forget(SendId),
    /// The page goes to the project, as T3 Code's does to one just added: a new thread with something typed in it moves
    /// there, and else the page shows the project's newest thread, or a new thread in it.
    Enter(ProjectAt),
    /// The chooser shows over what shows, choosing the project's defaults for its new threads.
    ChooseDefaults(ProjectAt),
    /// Said in the place's own notice line, where the shell puts it as [`SaidIn`] says.
    Say(SaidIn, String),
    /// The projects list says the project, by the name it showed by, is removed.
    Removed(String),
    /// The new thread the page shows starts, with what its box holds as its first message, and with `then_new` a new
    /// thread's page follows once it has.
    Start {
        then_new: bool,
    },
    /// The project of the page shown is the one last used.
    UseProject,
    /// What the page says under its bar goes.
    ClearNotes,
    /// The thread takes the title, as renaming it in the list gives it.
    Rename {
        thread: ThreadAt,
        title: String,
    },
    /// A new thread's page, in the project of the page shown.
    NewHere,
    ConfirmDiscardDraft,
    DiscardDraft,
    /// Asked in a dialog box over everything, as T3 Code asks in its confirm dialog. [`Feature::confirmed`] hears of it
    /// where the user goes on, and nothing does where they back out.
    Confirm(Confirmation),
    /// The new thread's worktree row shows and its branch takes the keyboard, or, with `false`, the row goes and the
    /// message box takes the keyboard.
    ShowWorktree(bool),
    /// The interface an update installed takes this one's place.
    Reopen,
    /// The new thread the page shows moves to the folder on the machine, keeping what was typed, as T3 Code moves a draft,
    /// and the page follows it there. Not where it is already, nor while it starts.
    MoveNew {
        machine: Machine,
        folder: String,
    },
    /// The command runs where it works: in the list, or else on the page, whichever a dialog or column showing over them
    /// covers, though one that works anywhere runs over what covers them.
    Run(Command),
    ResumeProject(GroupKey),
    /// The page shows the thread, opening it, and where `find` names a message, find shows the words there.
    Found {
        thread: ThreadAt,
        find: Option<(String, ItemId)>,
    },
    /// A new thread in the folder, with `text` in its box.
    New {
        machine: Machine,
        folder: String,
        text: Option<String>,
    },
    /// The dialog the opening names shows what it says, covering the page first where it does not show.
    OpenDialog(DialogOpen),
    /// The pane shows beside the page, opening it.
    OpenPane(Companion),
    /// Whatever more comes back under the ticket is no longer heard.
    StopHearing(Ticket),
}

/// A place with a notice line of its own, which a feature that is elsewhere says something in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaidIn {
    /// The projects list's status line, whether or not the list shows.
    List,
    /// Settings' notice line where Settings shows, and else a note on the page.
    Settings,
}

/// Lent to a feature for one call.
pub trait Context {
    fn model(&self) -> Model<'_>;

    /// Changes what the library holds through its commands.
    fn daemons(&mut self) -> &mut Daemons;

    fn queue(&mut self, ask: Ask);

    /// The next answer under the ticket a command gave out comes to [`Feature::heard`], or, should the link it went over
    /// drop first, [`Answer::Dropped`].
    fn hear(&mut self, ticket: Ticket) {
        self.queue(Ask::Hear(ticket, ticket.link()));
    }

    /// Asked in [`Feature::heard`] of a request that has more to answer: its next answer comes too, or, should the link
    /// drop first, [`Answer::Dropped`].
    fn keep_hearing(&mut self, ticket: Ticket, machine: Machine) {
        self.queue(Ask::Hear(ticket, Some(machine)));
    }

    /// Of a request still heard that the feature no longer waits on, so that nothing more reaches it, the link dropping
    /// included.
    fn stop_hearing(&mut self, ticket: Ticket) {
        self.queue(Ask::StopHearing(ticket));
    }

    /// The ticket its answer comes back to [`Feature::heard`] under, once handed to the link, and the project shows as being
    /// removed, wherever it is read, until the daemon answers.
    fn remove_project(&mut self, project: ProjectAt) -> Option<Ticket> {
        let ticket = self.model().daemons.remove_project(project)?;
        self.queue(Ask::Hear(ticket, Some(project.machine)));
        Some(ticket)
    }

    fn confirm(&mut self, confirmation: Confirmation) {
        self.queue(Ask::Confirm(confirmation));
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
    daemons: &'a mut Daemons,
    on: Machine,
    shown: Option<ThreadAt>,
    has_keys: bool,
    alone: bool,
    now: &'a dyn Fn() -> u64,
    standing: Standing,
    asks: Vec<Ask>,
}

impl<'a> Lent<'a> {
    /// As [`Model::new`].
    pub fn new(
        daemons: &'a mut Daemons,
        on: Machine,
        shown: Option<ThreadAt>,
        has_keys: bool,
        alone: bool,
        now: &'a dyn Fn() -> u64,
    ) -> Self {
        Self { daemons, on, shown, has_keys, alone, now, standing: Standing::default(), asks: Vec::new() }
    }

    pub fn standing(self, standing: Standing) -> Self {
        Self { standing, ..self }
    }

    pub fn done(self) -> Vec<Ask> {
        self.asks
    }
}

impl Context for Lent<'_> {
    fn model(&self) -> Model<'_> {
        Model::new(self.daemons, self.on, self.shown, self.has_keys, self.alone, self.now).standing(self.standing)
    }

    fn daemons(&mut self) -> &mut Daemons {
        self.daemons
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

    fn daemons(&mut self) -> &mut Daemons {
        self.around.daemons()
    }

    fn queue(&mut self, ask: Ask) {
        self.around.queue(ask);
    }
}
