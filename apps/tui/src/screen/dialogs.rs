//! A dialog can ask the screen to open or close another dialog. Give it back before acting on its requests.

use super::*;
use crate::chooser::ChooserSubject;
use crate::dialogs::{DialogOutcome, DialogSurroundings};
use crate::settings::{self, Act, Apart};
use lithium_client::daemons::WriterOffer;
use lithium_client::settings::Choice;
use std::cell::Ref;

pub(super) fn listen(screen: &Rc<RefCell<Screen>>) {
    let dialogs = screen.borrow().dialogs.clone();
    dialogs.borrow().branches.on_typed(redrawn(screen, |dialogs| dialogs.branches.typed()));
    dialogs.borrow().projects.on_typed(redrawn(screen, |dialogs| dialogs.projects.typed()));
    dialogs.borrow().settings.on_typed(redrawn(screen, |dialogs| dialogs.settings.typed()));
}

/// What is typed in a dialog's filter is taken, and what shows drawn again.
fn redrawn(screen: &Rc<RefCell<Screen>>, typed: impl Fn(&mut Dialogs) + 'static) -> impl FnMut(&mut Cx<'_>) + 'static {
    let screen = Rc::downgrade(screen);
    move |cx| {
        if let Some(screen) = screen.upgrade()
            && let Ok(mut screen) = screen.try_borrow_mut()
        {
            typed(&mut screen.dialogs.borrow_mut());
            screen.marks.over(cx.app());
        }
    }
}

struct DialogContext<'a> {
    screen: &'a mut Screen,
    queued: Vec<Ask>,
    removal_asked: bool,
}

impl Screen {
    pub(super) fn lend<R>(
        &mut self,
        app: &App,
        kind: DialogKind,
        lent: impl FnOnce(&mut Dialogs, &mut dyn DialogSurroundings) -> R,
    ) -> R {
        let (made, asks, removal_asked) = {
            let dialogs = Rc::clone(&self.dialogs);
            let mut around = DialogContext { screen: self, queued: Vec::new(), removal_asked: false };
            let made = lent(&mut dialogs.borrow_mut(), &mut around);
            (made, around.queued, around.removal_asked)
        };
        self.carry_out(app, &Instance::Dialog(kind), asks);
        if removal_asked {
            self.marks.list(app);
        }
        made
    }

    /// Does what the dialog of `kind` makes of a key or an answer, and says whether the dialog took it.
    pub(super) fn drive(
        &mut self,
        app: &App,
        kind: DialogKind,
        made: impl FnOnce(&mut Dialogs, &mut dyn DialogSurroundings) -> DialogOutcome,
    ) -> bool {
        let done = self.lend(app, kind, made);
        let took = !matches!(done, DialogOutcome::Passed);
        if took && self.stack().dialog() == Some(kind) {
            self.marks.over(app);
        }
        self.done(app, kind, done);
        took
    }

    fn done(&mut self, app: &App, kind: DialogKind, done: DialogOutcome) {
        match done {
            DialogOutcome::Passed | DialogOutcome::Took => {}
            DialogOutcome::Close => self.put_away(app),
            DialogOutcome::Settings(said) => {
                self.back_to_settings(app);
                if let Some(said) = said {
                    self.dialogs.borrow_mut().settings.tell(said);
                }
            }
            DialogOutcome::List => self.show_list(app),
            DialogOutcome::New { machine, folder, text } => self.new_with(app, machine, folder, text),
            DialogOutcome::Run(command) => {
                self.put_away(app);
                self.carry_out(app, &Instance::Dialog(kind), vec![Ask::Run(command)]);
            }
            DialogOutcome::Act(act) => self.settings_act(app, act),
            DialogOutcome::Apart(apart) => self.show_apart(app, apart),
        }
    }

    pub(super) fn dialog_key(&mut self, app: &App, kind: DialogKind, key: &KeyEvent) -> bool {
        // The key that showed the dialog puts it away, as the dialog does that.
        let shown_by = self.dialogs.borrow().get(kind).opened_by();
        let back = shown_by.is_some_and(|shown_by| {
            self.pressed(key, |command| (command == shown_by).then_some(true)) == KeyResolution::Runs(shown_by)
        });
        self.drive(app, kind, |dialogs, around| dialogs.get_mut(kind).key(app, key, back, around))
    }

    pub(super) fn providers(&mut self, app: &App, on: Machine, first: bool) {
        self.dialogs.borrow_mut().welcome.open(on, first, self.machines.hosts_projects(on));
        self.cover(app, DialogKind::Welcome);
    }

    /// The dialog shows over what showed, the column with the keys staying beneath it.
    pub(super) fn cover(&mut self, app: &App, kind: DialogKind) {
        match self.stack().keys() {
            Layer::Dialog(shown) => {
                self.cover.take_dialog();
                self.hide(app, shown);
            }
            Layer::Column(Column::Threads) => self.list.hide(),
            _ => {}
        }
        self.put_up(app, kind);
    }

    pub(super) fn put_up(&mut self, app: &App, kind: DialogKind) {
        if kind == DialogKind::Settings {
            self.interface.refresh_startup_checks();
        }
        self.cover.put_up(kind);
        self.tell_showing(app);
        app.blur();
        self.frame(app);
        self.marks.list(app);
        self.marks.page(app);
        self.marks.panes(app);
        // Shown, and given the keyboard, once it covers the page.
        self.lend(app, kind, |dialogs, around| dialogs.get_mut(kind).shown(app, around));
    }

    /// The palette and the keys view hide what they went over as they go.
    pub(super) fn hide(&mut self, app: &App, kind: DialogKind) {
        self.lend(app, kind, |dialogs, around| {
            let dialog = dialogs.get_mut(kind);
            dialog.hide();
            dialog.hidden(app, around);
        });
        if matches!(kind, DialogKind::Search | DialogKind::Keys)
            && let Some((Some(from), _)) = self.cover.take_searched_from()
        {
            self.hide(app, from);
        }
    }

    pub(super) fn draw_dialog(&mut self, app: &App) {
        if let Some(kind) = self.stack().dialog() {
            self.lend(app, kind, |dialogs, around| dialogs.get_mut(kind).draw(app, around));
        }
    }

    pub(super) fn not_stopped(&mut self, app: &App, id: ThreadAt, task: u32, reason: &str) {
        if self.stack().dialog() == Some(DialogKind::Agents) && self.shown_id() == Some(id) {
            self.dialogs.borrow_mut().agents.not_stopped(task, reason);
            self.marks.over(app);
        } else {
            self.tell(id, &agents::not_stopped(reason));
        }
    }

    pub(super) fn apply_preferences(&mut self, app: &App) {
        let Some(profile) = self.daemons.machines_listed().and_then(|group| group.preferences.as_deref()) else {
            return;
        };
        let values = profile.effective();
        if let Some(calls) = values.tool_calls.filter(|calls| self.visibility.chosen() != *calls) {
            self.settings_act(app, Act::Chose(Choice::ToolCalls(calls)));
        }
        if let Some(show) = values.loaded_skills.filter(|show| self.interface.shows_loaded_skills() != *show) {
            self.settings_act(app, Act::Chose(Choice::LoadedSkills(show)));
        }
        if let Some(lane) = values.readable_line_length.filter(|lane| self.interface.keeps_readable() != *lane) {
            self.settings_act(app, Act::Chose(Choice::Readable(lane)));
        }
        if let Some(all) = values.every_project.filter(|all| self.interface.lists_every_project() != *all) {
            self.settings_act(app, Act::Chose(Choice::EveryProject(all)));
        }
    }

    fn settings_values(&self, app: &App) -> settings::SettingsValues {
        let offered = self.offered(self.on);
        let mut machines = self.machines.all();
        machines.sort_by_key(|machine| *machine != self.on);
        let providers = machines
            .into_iter()
            .map(|machine| settings::Host {
                machine,
                name: if machine == Machine::HERE {
                    "This machine".to_owned()
                } else {
                    one_line(app, &self.machines.name(machine))
                },
                controller: self.machines.is_controller(machine),
                dormant: self.daemons.dormant(machine),
                up: self.up(machine),
                accounts: self
                    .offered(machine)
                    .filter(|_| self.up(machine) && (machine == Machine::HERE || self.list.has_listed(machine)))
                    .map(|offer| offer.accounts),
            })
            .collect();
        let group = self.daemons.machines_listed();
        settings::SettingsValues {
            on: self.on,
            models: self.daemons.models().clone(),
            machine: self.machine_named(app, self.on),
            theme: self.look.choice(),
            themes: self.look.offered(),
            notify: self.notifications.mode(),
            preferences: group.and_then(|group| group.preferences.clone()),
            presets: group.map(|group| group.presets.clone()).unwrap_or_default(),
            in_force: settings::in_force(
                group.and_then(|group| group.preferences.as_deref()),
                self.interface.kept(),
                &self.visibility,
            ),
            startup_checks: self.interface.checks_updates_on_startup(),
            mode: offered.as_ref().map(|offered| offered.default_mode).unwrap_or_default(),
            agents_start_fast: offered.as_ref().is_some_and(|offered| offered.agents_start_fast),
            writer: offered.as_ref().and_then(|offered| offered.writer.clone()).map(|offer| offer.writer),
            providers,
            projects: self.list.in_settings(app, &|machine| self.up(machine)),
        }
    }

    pub(super) fn back_to_settings(&mut self, app: &App) {
        if self.stack().keys() == Layer::Column(Column::Threads) && !self.dialogs.borrow().settings.opened_from_list() {
            self.reveal(app);
        }
        self.cover(app, DialogKind::Settings);
    }

    fn show_apart(&mut self, app: &App, apart: Apart) {
        match apart {
            Apart::Keys => self.show_search(app, DialogKind::Keys),
            Apart::Schedules => self.cover(app, DialogKind::Schedules),
            Apart::Linear => {
                self.dialogs.borrow_mut().issues.show_key(self.on);
                self.cover(app, DialogKind::Issues);
            }
            Apart::Machines => {
                self.lend(app, DialogKind::Machines, |dialogs, around| dialogs.machines.open(false, around));
            }
            Apart::Archived => {
                self.show_list(app);
                self.list.show_archived();
                self.list_changed(app);
            }
        }
    }

    fn say_unless(&self, told: bool) {
        if !told {
            self.dialogs.borrow_mut().settings.tell("Not changed, as the daemon could not be reached.");
        }
    }

    fn settings_act(&mut self, app: &App, act: Act) {
        match act {
            Act::Notify(mode) => {
                if let Some(refused) = self.notifications.choose(app, mode) {
                    self.dialogs.borrow_mut().settings.tell(refused);
                }
            }
            Act::Chose(Choice::Mode(mode)) => {
                let told = self.daemons.set_default_mode(self.on, mode);
                self.say_unless(told);
            }
            Act::Chose(Choice::AgentsStartFast(allowed)) => {
                let told = self.daemons.let_agents_start_fast(self.on, allowed);
                self.say_unless(told);
            }
            Act::Chose(Choice::Theme(choice)) => {
                self.look.choose(choice);
                theme::follow(&mut self.look, app);
                self.retheme(app);
            }
            Act::Chose(Choice::ToolCalls(visibility)) => {
                self.visibility.choose(visibility);
                let children = self.children_shown().map(|(_, conversation)| conversation);
                let shown = match &*self.page.shown {
                    PageContents::Thread(conversation) => Some(conversation),
                    PageContents::New(_) => None,
                };
                for conversation in shown.into_iter().chain(children) {
                    conversation.borrow_mut().set_visibility(app, visibility);
                }
            }
            Act::Configure(action) => {
                self.drive(app, DialogKind::Settings, |dialogs, around| {
                    dialogs.settings.configuration.run(app, action, around);
                    DialogOutcome::Took
                });
            }
            Act::StartupChecks => {
                if !self.interface.toggle_startup_checks() {
                    self.dialogs.borrow_mut().settings.tell("Could not save startup checks. The setting is unchanged.");
                }
            }
            Act::Manage(action) => {
                self.drive(app, DialogKind::Settings, |dialogs, around| {
                    dialogs.settings.updates.run(action, &mut settings::Releasing(around));
                    DialogOutcome::Took
                });
            }
            Act::Chose(Choice::LoadedSkills(show)) => {
                self.interface.show_loaded_skills(show);
                self.marks.page(app);
            }
            Act::Chose(Choice::Readable(readable)) => {
                self.interface.keep_readable(readable);
                self.page.keep_readable(readable);
                self.marks.page(app);
                self.marks.panes(app);
            }
            Act::Chose(Choice::EveryProject(every)) => {
                self.interface.list_every_project(every);
                self.list.list_every_project(every);
                self.list_changed(app);
            }
            Act::Chose(Choice::Connect(machine)) => self.daemons.connect(machine),
            Act::Chose(Choice::Accounts) => self.cover(app, DialogKind::Accounts),
            Act::Chose(Choice::Writer) => self.cover(app, DialogKind::Writer),
            Act::Project(project) => self.show_defaults(app, project),
            Act::Setup(project) => self.show_setup(app, project),
            // Asked of the daemon by Settings itself.
            Act::Chose(Choice::EditGroup(_))
            | Act::Chose(Choice::FollowPreset(_))
            | Act::Chose(Choice::ResetPreference(_))
            | Act::Chose(Choice::Provider(..))
            | Act::Chose(Choice::RefreshProviders(_))
            | Act::Remove(_)
            | Act::Environment(_)
            | Act::Home(_)
            | Act::MakeHome { .. } => {}
        }
        self.marks.over(app);
    }

    fn show_setup(&mut self, app: &App, id: ProjectAt) {
        let Some(project) = self.list.on(id.machine).project(id.id).cloned() else {
            self.dialogs.borrow_mut().settings.tell("Not opened, as the daemon could not be reached.");
            return;
        };
        let name = self.list.project_named(app, id).map(|(title, on)| format!("{title}{on}")).unwrap_or_default();
        self.cover(app, DialogKind::Setup);
        self.dialogs.borrow_mut().setup.show(app, id, &project, &name);
    }

    pub(super) fn show_defaults(&mut self, app: &App, id: ProjectAt) {
        let available = self.list.available_for_settings(id, &|machine| self.up(machine));
        let machine = available.machine;
        if machine != Machine::HERE && self.machines.has(machine) && self.up(machine) && !self.list.has_listed(machine)
        {
            self.daemons.connect(machine);
            self.dialogs.borrow_mut().settings.wait_for_defaults(id, machine);
            return;
        }
        let id = available;
        let on = self.list.on(id.machine);
        let Some(project) = on.project(id.id) else { return };
        let defaults = project.defaults.clone();
        let title = self.list.project_named(app, id).map(|(title, on)| format!("{title}{on}")).unwrap_or_default();
        let own = defaults.model.as_ref().map(|model| model.agent.as_str());
        let (agents, mode) = match self.offered(id.machine) {
            Some(offered) => (offered.offered_to_choose(own), offered.default_mode),
            None => Default::default(),
        };
        self.cover_with_chooser(app, Some(id), ChooserSubject::Defaults { title, agents, defaults, mode });
    }

    /// `defaults` is the project whose defaults it chooses.
    fn cover_with_chooser(&mut self, app: &App, defaults: Option<ProjectAt>, choosing: ChooserSubject) {
        let on = defaults.map_or(self.on, |project| project.machine);
        self.cover(app, DialogKind::Chooser);
        let offered = self.offered(on);
        let offered = offered.as_ref();
        let remembered = offered.map(|offered| offered.remembered.clone()).unwrap_or_default();
        let names = offered.map(DaemonOffer::names).unwrap_or_default();
        let agents = {
            let mut dialogs = self.dialogs.borrow_mut();
            dialogs.chooser.show(app, on, defaults, choosing, remembered, names);
            dialogs.chooser.agents().to_vec()
        };
        for agent in agents {
            let _ = self.daemons.refresh_models(on, agent);
        }
    }
}

impl Context for DialogContext<'_> {
    fn model(&self) -> Model<'_> {
        self.screen.model()
    }

    fn daemons(&mut self) -> &mut Daemons {
        &mut self.screen.daemons
    }

    fn queue(&mut self, ask: Ask) {
        self.queued.push(ask);
    }

    fn remove_project(&mut self, project: ProjectAt) -> Option<Ticket> {
        let ticket = self.screen.daemons.remove_project(project)?;
        self.queue(Ask::Hear(ticket, Some(project.machine)));
        self.removal_asked = true;
        Some(ticket)
    }
}

impl DialogSurroundings for DialogContext<'_> {
    fn start_waits(&self, app: &App) -> Option<String> {
        self.screen.start_waits(app)
    }

    fn on(&self) -> Machine {
        self.screen.on
    }

    fn reachable(&self) -> bool {
        self.screen.reachable()
    }

    fn up(&self, machine: Machine) -> bool {
        self.screen.up(machine)
    }

    fn down(&self) -> Option<&'static str> {
        feature::down_word(&self.screen.daemons, self.screen.on).map(|(word, _)| word)
    }

    fn now(&self) -> u64 {
        (self.screen.now)()
    }

    fn starting(&self) -> bool {
        self.screen.starting()
    }

    fn machine_named(&self, app: &App, machine: Machine) -> Option<String> {
        self.screen.machine_named(app, machine)
    }

    fn list(&self) -> &List {
        &self.screen.list
    }

    fn thread(&self) -> Option<Arc<Thread>> {
        self.screen.daemons.thread(self.screen.shown_id()?)
    }

    fn here(&self) -> (String, Option<String>, Option<ProjectAt>) {
        self.screen.here()
    }

    fn new_project(&self) -> Option<ProjectAt> {
        self.screen.new_project()
    }

    fn home(&self) -> Option<&str> {
        self.screen.home.as_deref()
    }

    fn agents(&self) -> Option<(String, Lineage)> {
        self.screen.agents_of()
    }

    fn writer(&self, machine: Machine) -> Option<WriterOffer> {
        self.screen.offered(machine).and_then(|offered| offered.writer)
    }

    fn held(&self, app: &App) -> settings::SettingsValues {
        self.screen.settings_values(app)
    }

    fn bindings(&self) -> Ref<'_, Keys> {
        self.screen.keys.borrow()
    }

    fn disconnected(&self, name: &str) -> Option<Disconnected> {
        self.screen.machines.named(name).and_then(|machine| self.screen.daemons.down(machine))
    }

    fn rewind(&mut self, id: ThreadAt, message: ItemId, files: bool, prompt: String) {
        if !self.screen.reachable() {
            return;
        }
        if let Some(ticket) = self.screen.daemons.rewind(id, message, files) {
            self.screen.asked.expect(ticket, PendingRequest::Rewind { thread: id.id, prompt });
        }
    }
}
