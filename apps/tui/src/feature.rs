//! Each command belongs to one feature, which its row in [`lithium_client::keys::COMMANDS`] names. The feature says
//! whether the command can run, the word its key is named by and its title, and what running it does, and it hears the
//! answers to what it asked of a daemon. It acts through a [`Context`] lent to it for one call: [`Model`], and the
//! context's sending and asking, face the daemons and name nothing of the terminal, so that they can become the client
//! library's own surface; what the feature wants of the shell around it is queued as an [`Ask`], which the shell
//! carries out once the feature has returned, since the feature is held while it runs.
//!
//! A command runs in the feature where the keys are, but an answer goes back to the feature that asked, wherever the
//! keys have gone since: the shell files each asking under the feature it lent the context to. Dialogs and panes act
//! through a context too, as they take keys and clicks.

use crate::confirm::Confirm;
use crate::dialogs::DialogOpen;
use crate::links::Target;
use crate::page::Note;
use lithium_client::changes::Mutations;
use lithium_client::daemons::{DaemonOffer, Daemons, MachinesListed, NextMessage, Ticket};
use lithium_client::data::{
    BranchList, CommandList, GitStanding, ItemId, ModelList, OrganizeAction, PrivateRequest, Project, ProjectId,
    Selection, SendId, Thread,
};
use lithium_client::down;
use lithium_client::group::GroupKey;
use lithium_client::home;
use lithium_client::keys::{Command, DialogKind, entry_of};
use lithium_client::machine::{FolderAt, Machine, ProjectAt, ThreadAt};
pub use lithium_client::palette::Tone;
use lithium_client::panes::Companion;
use lithium_client::response::Response;
use lithium_client::unsent::{Draft, DraftOf, Unsent};
use opentui::prelude::App;
use std::sync::Arc;

/// What a view of what the machine's daemon has says of it while the link is down.
pub fn down_word(daemons: &Daemons, machine: Machine) -> Option<(&'static str, Tone)> {
    Some(down::word(machine, daemons.down(machine)?.outage, daemons.updating(machine), true))
}

pub trait Feature {
    /// Asked only of the feature's own commands.
    fn available(&self, _app: &App, _command: Command, _model: &Model) -> bool {
        false
    }

    /// Why the command cannot run, as its own rule says it, where it has one: a slash command's, or the thread's it acts
    /// on. Asked where the command does not work. `None`, the default, leaves search to say why.
    fn why_not(&self, _app: &App, _command: Command, _model: &Model) -> Option<&'static str> {
        None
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
pub struct Listed(pub Option<ProjectAt>);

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

    /// As asked of a feature acting on a thread beside the page's, whose draft and choices it then uses.
    pub fn for_thread(self, id: ThreadAt) -> Self {
        Self { on: id.machine, shown: Some(id), ..self }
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

    /// As [`Daemons::mutations`].
    pub fn mutations(&self, id: ThreadAt) -> Option<Mutations> {
        self.daemons.mutations(id)
    }

    /// As [`Daemons::private_request`].
    pub fn private_request(&self, id: ThreadAt) -> Option<Box<PrivateRequest>> {
        self.daemons.private_request(id)
    }

    /// Whether the thread is being rewound, asked from here.
    pub fn rewinding(&self, id: ThreadAt) -> bool {
        self.daemons.rewinding(id)
    }

    /// Whether something sent to the thread has yet to show the daemon took it.
    pub fn unsettled(&self, id: ThreadAt) -> bool {
        self.daemons.unsettled(id)
    }

    /// Whether the daemon of the page's machine takes up a failed run again.
    pub fn resumes_runs(&self) -> bool {
        self.daemons.resumes_runs(self.on)
    }

    /// Read from the copy the daemons are followed by.
    pub fn thread_shown(&self) -> Option<Arc<Thread>> {
        self.thread(self.shown?)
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
        lithium_client::chooser::needs_provider(self)
    }

    pub fn refuses_agent(&self) -> bool {
        lithium_client::chooser::refuses_agent(self)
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

    /// The project of the page's thread, or the one its new thread would start in, on the page's machine.
    pub fn project_shown(&self) -> Option<ProjectId> {
        match self.shown {
            Some(at) => Some(self.thread(at)?.project),
            None => self.daemons.new_project(self.on),
        }
    }

    /// The new thread's project, where another machine could be given it; nothing for a thread.
    pub fn addable(&self) -> Option<ProjectAt> {
        if self.shown.is_some() { None } else { self.daemons.new_addable(self.on) }
    }

    /// The project of the page's thread, or of its new thread, where another machine could be given it.
    pub fn project_to_add(&self) -> Option<ProjectAt> {
        if let Some(Listed(project)) = self.listed() {
            return project.filter(|id| self.daemons.can_add(*id));
        }
        let Some(id) = self.shown else { return self.addable() };
        let project = ProjectAt::new(id.machine, self.thread(id)?.project);
        self.daemons.can_add(project).then_some(project)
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

    /// The group as this machine's daemon last listed it, once it has.
    pub fn machines_listed(&self) -> Option<&MachinesListed> {
        self.daemons.machines_listed()
    }

    /// A machine that runs no work, with no peers, needs a machine before it can offer a project.
    pub fn needs_peer(&self) -> Option<&MachinesListed> {
        home::needs_peer(self.machines_listed(), &self.daemons.machines().read())
    }

    /// The models the agent lists on the page's machine, once it has listed them.
    pub fn models(&self, agent: &str) -> Option<ModelList> {
        self.models_on(self.on, agent)
    }

    pub fn models_on(&self, machine: Machine, agent: &str) -> Option<ModelList> {
        self.daemons.models().list(machine, agent)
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

    pub fn offers_copy(&self) -> bool {
        self.shown.is_none() && self.daemons.offers_copy(self.on)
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

    pub fn runs_next(&self) -> NextMessage {
        match self.shown {
            Some(id) => self.daemons.runs_next(id),
            None => NextMessage { agent: self.agent(), selection: self.selection(), changes_settings: false },
        }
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
    AgentEnabled(Machine),
    SkipSetup,
    Paired(lithium_client::welcome::Setup),
    FirstProject(Machine, Option<ProjectAt>),
    PermissionsSet,
    /// The page shows the thread, opening it.
    Open(ThreadAt),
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
    /// Said under the bar of the page it was asked from, a side chat's in its pane, or else the thread's.
    Note(String),
    /// Said of the key just pressed, where the user is, until the next key or click.
    Remark(Note),
    /// What that page's message box holds changed, as though typed: the conversation marks the message edited, the box's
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
    /// Said of the thread: on its page where one shows it, and else kept with its draft until one does.
    Tell(ThreadAt, String),
    /// The projects list asks the thread's daemon for the change and tells of the answer as it does of its own rows': for
    /// the thread whose conversation has the keys, on the page or in a side chat's pane.
    Organize(ThreadAt, OrganizeAction),
    /// The thread marked in Settings, independent of the row in the projects column.
    Archived(ThreadAt, Command),
    /// What is kept for a thread deleted, named by the message that started it, goes: its saved panes.
    Forget(SendId),
    /// The page goes to a project just added: a new thread with something typed in it moves there, and else the
    /// page shows the project's newest thread, or a new thread in it.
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
    /// What that page says under its bar goes.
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
    /// Asked in a dialog box over everything. [`Feature::confirmed`] hears of it where the user goes on, and nothing
    /// does where they back out.
    Confirm(Confirmation),
    /// The new thread's worktree row shows and its branch takes the keyboard, or, with `false`, the row goes and the
    /// message box takes the keyboard.
    ShowWorktree(bool),
    /// The interface an update installed takes this one's place.
    Reopen,
    /// The new thread the page shows moves to the folder on the machine, keeping what was typed, and the page follows
    /// it there. Not where it is already, nor while it starts.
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

    fn note(&mut self, note: String) {
        self.queue(Ask::Note(note));
    }

    /// Said of the key just pressed, until the next key or click.
    fn remark(&mut self, said: Note) {
        self.queue(Ask::Remark(said));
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

/// The context around, as it is for a thread in a pane beside the page's, which acts on that thread as the page acts on
/// the one it shows.
pub struct Beside<'c> {
    around: &'c mut dyn Context,
    thread: ThreadAt,
}

impl<'c> Beside<'c> {
    pub fn new(around: &'c mut dyn Context, thread: ThreadAt) -> Self {
        Self { around, thread }
    }
}

impl Context for Beside<'_> {
    fn model(&self) -> Model<'_> {
        self.around.model().for_thread(self.thread)
    }

    fn daemons(&mut self) -> &mut Daemons {
        self.around.daemons()
    }

    fn queue(&mut self, ask: Ask) {
        self.around.queue(ask);
    }
}
