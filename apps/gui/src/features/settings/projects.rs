//! The projects page, whose rows and rules are the client library's ([`lithium_client::settings::projects`]): each
//! project with what its new threads start on, its setup command, its environment, its preferred machine and its
//! checkouts. Its defaults are chosen in the chooser, which comes back here; its setup command, its environment, its
//! workflows and its preferred machine each show in the page's place until Escape; a removal or a new preferred machine
//! is confirmed first.

use super::adding::Page as AddingPage;
use super::environment::Page as EnvironmentPage;
use super::setup::{Setup, SetupKey};
use super::workflows::Page as WorkflowsPage;
use super::{Act, DesktopFit, Line, Settings};
use crate::daemons::Daemons;
use crate::feature::{Ask, Confirmation, Opening, SaidIn, Word};
use crate::keys::Hint;
use crate::listing::Listed;
use crate::look::one_line;
use gpui::{AnyElement, App, Context, FocusHandle, Keystroke, Window};
use lithium_client::client::{Outcome, Ticket};
use lithium_client::data::Defaults;
use lithium_client::link::DROPPED;
use lithium_client::listing::{self, REMOVE_DROPPED};
use lithium_client::local::home;
use lithium_client::machine::{Machine, ProjectAt};
use lithium_client::palette::Tone;
use lithium_client::response::Response;
use lithium_client::response::project::ProjectResponse;
use lithium_client::settings::adding::Add;
use lithium_client::settings::environment::Edit;
use lithium_client::settings::projects::{self, ProjectHeld, ProjectRow};
use lithium_client::settings::workflows::WorkflowRow;

/// What waits on a machine's daemon to list its projects before it can go on.
#[derive(Clone, Copy)]
enum Waiting {
    Defaults(ProjectAt),
    Removal(ProjectAt),
}

#[derive(Default)]
pub struct Projects {
    /// The project whose preferred checkout is being chosen, by what it is named by.
    homing: Option<ProjectAt>,
    environment: Option<EnvironmentPage>,
    workflows: Option<WorkflowsPage>,
    adding: AddingPage,
    setup: Option<Setup>,
    /// What the confirmation shown asks.
    asking: Option<ProjectRow>,
    waiting: Option<(Waiting, Machine)>,
    /// The removals asked, with the name each project shows by once removed.
    removals: Vec<(Ticket, String)>,
    preferring: Vec<Ticket>,
    /// The setup commands saved.
    saving: Vec<Ticket>,
}

/// Every project, as the page shows it.
fn held(cx: &App) -> Vec<ProjectHeld> {
    let read = Listed::of(cx);
    let snapshot = read.snapshot();
    let home = home().map(|home| home.to_string_lossy().into_owned());
    let up = |machine| snapshot.up(machine);
    projects::held(&read.groups(), &snapshot.roster(), home.as_deref(), &up, &DesktopFit)
}

/// The page with nothing open on it, which search also reads.
pub fn page(cx: &App) -> Vec<Line> {
    rows(&held(cx), cx)
}

fn rows(held: &[ProjectHeld], cx: &App) -> Vec<Line> {
    let snapshot = Daemons::global(cx).snapshot();
    let starts_on = |machine, defaults: &Defaults| {
        projects::starts_on(defaults, |model| {
            one_line(&snapshot.model_name(machine, model.agent.clone(), model.model.clone()))
        })
    };
    projects::projects(held, &starts_on, &DesktopFit)
}

/// What a reason the daemon gave reads as.
fn refused(outcome: &Outcome) -> Option<String> {
    match outcome {
        Outcome::Response(Response::Refused(reason)) => Some(one_line(reason)),
        Outcome::Dropped | Outcome::NotSent(_) => Some(DROPPED.to_owned()),
        _ => None,
    }
}

impl Projects {
    /// The page is entered afresh: the models its defaults name are asked for, so that they show by name.
    pub fn entered(&mut self, cx: &App) {
        let adding = std::mem::take(&mut self.adding);
        *self = Self { removals: std::mem::take(&mut self.removals), adding, ..Self::default() };
        self.ask_models(cx);
    }

    fn ask_models(&self, cx: &App) {
        let daemons = Daemons::global(cx);
        let Some(client) = daemons.client() else { return };
        let list = daemons.snapshot().list();
        for (at, project) in &list.projects {
            if list.listed.contains(&at.machine)
                && let Some(model) = &project.defaults.model
            {
                client.ask_models(at.machine, model.agent.clone());
            }
        }
    }

    /// What it lets go of as Settings goes: the environment, with anything typed in it.
    pub fn put_away(&mut self, cx: &App) {
        if let Some(environment) = self.environment.take() {
            environment.put_away(cx);
        }
        if let Some(workflows) = self.workflows.take() {
            workflows.put_away(cx);
        }
        self.adding.close(&mut None, cx);
        (self.setup, self.homing, self.asking, self.waiting) = (None, None, None, None);
    }

    /// Whether the setup command or the environment holds what is not yet saved.
    pub fn has_input(&self, cx: &App) -> bool {
        self.setup.as_ref().is_some_and(|setup| setup.has_input(cx))
            || self.environment.as_ref().is_some_and(EnvironmentPage::has_input)
            || self.workflows.as_ref().is_some_and(WorkflowsPage::typing)
            || self.adding.has_input()
    }

    pub fn setup_mut(&mut self) -> Option<&mut Setup> {
        self.setup.as_mut()
    }

    pub fn lines(&self, cx: &App) -> Vec<Line> {
        if let Some(adding) = self.adding.lines() {
            return adding;
        }
        if let Some(environment) = &self.environment {
            return environment.lines(&held(cx));
        }
        if let Some(workflows) = &self.workflows {
            return workflows.lines(&held(cx));
        }
        if let Some(homing) = self.homing {
            let held = held(cx);
            return projects::homing(&held, homing).map(projects::homes).unwrap_or_default();
        }
        let mut held = held(cx);
        self.adding.follow(&mut held);
        rows(&held, cx)
    }

    pub fn title(&self, cx: &App) -> Option<String> {
        if let Some(title) = self.adding.title() {
            return Some(title);
        }
        if let Some(environment) = &self.environment {
            return Some(environment.title(&held(cx)));
        }
        if let Some(workflows) = &self.workflows {
            return Some(workflows.title(&held(cx)));
        }
        if let Some(setup) = &self.setup {
            return Some(setup.title());
        }
        let held = held(cx);
        self.homing.and_then(|homing| projects::homing(&held, homing)).map(projects::homes_title)
    }

    /// What shows in place of the rows, where something is typed.
    pub fn body(&self, cx: &mut Context<Settings>) -> Option<AnyElement> {
        if let Some(setup) = &self.setup {
            return Some(setup.body(cx));
        }
        if let Some(workflows) = &self.workflows {
            return workflows.body(cx);
        }
        self.environment.as_ref().and_then(|environment| environment.body(cx)).or_else(|| self.adding.body(cx))
    }

    /// The keys of what is open, where it names its own.
    pub fn hints(&self, cursor: Option<Act>) -> Option<Vec<Hint>> {
        if let Some(setup) = &self.setup {
            return Some(setup.hints());
        }
        if let Some(workflows) = &self.workflows {
            return Some(workflows.hints(cursor));
        }
        self.environment.as_ref().map(|environment| environment.hints(cursor)).or_else(|| self.adding.hints(cursor))
    }

    pub fn field_focus(&self, cx: &App) -> Option<FocusHandle> {
        if let Some(setup) = &self.setup {
            return setup.field_focus(cx);
        }
        if let Some(workflows) = &self.workflows {
            return workflows.field_focus(cx);
        }
        let environment = self.environment.as_ref().and_then(|environment| environment.field_focus(cx));
        environment.or_else(|| self.adding.field_focus(cx))
    }

    /// A key, while the page shows: what is open takes it first, and Escape closes it. Says whether it took the key,
    /// with what to say; `None` leaves it to Settings, and a field types what is not taken.
    pub fn key(
        &mut self,
        keystroke: &Keystroke,
        cursor: &mut Option<Act>,
        focus: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Settings>,
    ) -> Option<(bool, Option<String>)> {
        if let Some(setup) = &mut self.setup {
            return match setup.key(keystroke, focus, window, cx)? {
                SetupKey::Took => Some((true, None)),
                SetupKey::Passed => Some((false, None)),
                SetupKey::Back => {
                    *cursor = Some(Act::Project(ProjectRow::Setup(setup.project())));
                    self.setup = None;
                    window.focus(focus, cx);
                    Some((true, None))
                }
                SetupKey::Save(project, actions) => {
                    *cursor = Some(Act::Project(ProjectRow::Setup(project)));
                    self.setup = None;
                    window.focus(focus, cx);
                    let said = match Daemons::global(cx).client() {
                        Some(client) => {
                            self.saving.push(client.set_project_actions(project, actions));
                            None
                        }
                        None => Some("Not saved, as the daemon could not be reached.".to_owned()),
                    };
                    Some((true, said))
                }
            };
        }
        if let Some(environment) = &mut self.environment {
            let (taken, closed, said) = environment.key(keystroke, cursor, focus, window, cx)?;
            if closed {
                self.close_environment(cursor, cx);
            }
            return Some((taken, said));
        }
        if self.adding.shows() {
            return self.adding.key(keystroke, cursor, focus, window, cx);
        }
        if let Some(of) = self.homing
            && keystroke.key == "escape"
            && !keystroke.modifiers.modified()
        {
            self.homing = None;
            *cursor = Some(Act::Project(ProjectRow::Home(of)));
            return Some((true, None));
        }
        None
    }

    fn close_environment(&mut self, cursor: &mut Option<Act>, cx: &App) {
        if let Some(environment) = self.environment.take() {
            *cursor = Some(Act::Project(ProjectRow::Environment(environment.opened())));
            environment.put_away(cx);
        }
    }

    /// An edit of the environment, chosen by its row.
    pub fn edit(
        &mut self,
        edit: Edit,
        cursor: &mut Option<Act>,
        focus: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Settings>,
    ) -> Option<String> {
        let environment = self.environment.as_mut()?;
        let (closed, said) = environment.step(edit, cursor, focus, window, cx);
        if closed {
            self.close_environment(cursor, cx);
        }
        said
    }

    /// A key while the workflows show. Says whether it took it, with the row it does; `None` leaves it to Settings.
    pub fn workflow_key(&mut self, keystroke: &Keystroke, cx: &App) -> Option<(bool, Option<WorkflowRow>)> {
        let workflows = self.workflows.as_mut()?;
        match workflows.key(keystroke, cx) {
            Some(row) => Some((true, row)),
            // The field types it.
            None => workflows.typing().then_some((false, None)),
        }
    }

    /// A row of the workflows, chosen or done by a key.
    pub fn workflow(
        &mut self,
        row: WorkflowRow,
        cursor: &mut Option<Act>,
        focus: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Settings>,
    ) -> Option<String> {
        let page = self.workflows.as_mut()?;
        let (closed, said) = page.step(row, &held(cx), cursor, cx);
        page.follow(focus, window, cx);
        if closed && let Some(page) = self.workflows.take() {
            *cursor = Some(Act::Project(ProjectRow::Workflows(page.project())));
            page.put_away(cx);
        }
        said
    }

    /// Whether a script is being read, which the keys scroll.
    pub fn reading(&self) -> bool {
        self.workflows.as_ref().is_some_and(WorkflowsPage::reading)
    }

    /// The answer to what the workflows asked, where it is, with what to say of it.
    pub fn heard_workflows(
        &mut self,
        ticket: Ticket,
        outcome: &Outcome,
        cursor: &mut Option<Act>,
        focus: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Settings>,
    ) -> Option<Option<String>> {
        let page = self.workflows.as_mut()?;
        let said = page.answered(ticket, outcome, cursor)?;
        page.follow(focus, window, cx);
        Some(said)
    }

    /// A row of the page that adds a project, or a key on it.
    pub fn add(
        &mut self,
        add: Add,
        cursor: &mut Option<Act>,
        focus: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Settings>,
    ) -> Option<String> {
        self.adding.step(add, cursor, focus, window, cx)
    }

    /// Whether the answer was to adding a project.
    pub fn heard_adding(
        &mut self,
        ticket: Ticket,
        outcome: &Outcome,
        cursor: &mut Option<Act>,
        cx: &mut Context<Settings>,
    ) -> bool {
        self.adding.answered(ticket, outcome, cursor, cx)
    }

    /// A row of the page is chosen. Says what to say, where something stands in the way.
    pub fn chose(
        &mut self,
        row: ProjectRow,
        cursor: &mut Option<Act>,
        focus: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Settings>,
    ) -> Option<String> {
        match row {
            ProjectRow::Defaults(at) => self.defaults(at, cx),
            ProjectRow::Setup(at) => {
                let read = Listed::of(cx);
                let Some(project) = read.list().projects.get(&at) else {
                    return Some("Not opened, as the daemon could not be reached.".to_owned());
                };
                let roster = read.snapshot().roster();
                let name = |machine| one_line(&roster.name(machine));
                let (title, on) = listing::project_named(read.list(), read.key_of(), at, name).unwrap_or_default();
                self.setup = Some(Setup::new(at, project, format!("{}{on}", one_line(&title)), window, cx));
                None
            }
            ProjectRow::Environment(at) => {
                let mut environment = EnvironmentPage::new(at, window, cx);
                let (_, said) = environment.step(Edit::Open(at), cursor, focus, window, cx);
                self.environment = Some(environment);
                said
            }
            ProjectRow::Workflows(at) => {
                self.workflows = Some(WorkflowsPage::new(at, window, cx));
                self.workflow(WorkflowRow::Open(at), cursor, focus, window, cx)
            }
            ProjectRow::Home(of) => {
                (self.homing, *cursor) = (Some(of), None);
                None
            }
            ProjectRow::Add(at) => self.adding.open(at, &held(cx), cursor, focus, window, cx),
            ProjectRow::Remove(at) => self.ask_removal(at, cx),
            ProjectRow::MakeHome { of, to } => {
                let held = held(cx);
                let refused = projects::refused(&held).into_iter().find(|(refused, _)| *refused == row);
                if let Some((_, why)) = refused {
                    return Some(why);
                }
                let read = Listed::of(cx);
                let roster = read.snapshot().roster();
                let name = |machine| one_line(&roster.name(machine));
                let (title, _) = listing::project_named(read.list(), read.key_of(), of, name)?;
                let question = projects::prefer_question(&one_line(&roster.name(to.machine)), &one_line(&title));
                self.asking = Some(row);
                cx.emit(Ask::Confirm(Confirmation::new(question, "", ["Cancel", "Prefer"])));
                None
            }
        }
    }

    /// The chooser, on the defaults of a checkout of the project that is up, once its machine has listed its projects.
    fn defaults(&mut self, at: ProjectAt, cx: &mut Context<Settings>) -> Option<String> {
        let read = Listed::of(cx);
        let snapshot = read.snapshot();
        let roster = snapshot.roster();
        let up = |machine| snapshot.up(machine);
        let group = read.group(read.group_of(at));
        let at = projects::available(group.as_ref(), &roster, at, &up);
        let machine = at.machine;
        if machine != Machine::HERE && roster.has(machine) && up(machine) && !read.list().listed.contains(&machine) {
            if let Some(client) = Daemons::global(cx).client() {
                client.connect(machine);
            }
            self.waiting = Some((Waiting::Defaults(at), machine));
            return Some("Connecting…".to_owned());
        }
        cx.emit(Ask::PutUp(Opening::Defaults(at)));
        None
    }

    /// Asked of the checkout's own daemon, which must have listed it so that the threads it names are its own.
    fn ask_removal(&mut self, at: ProjectAt, cx: &mut Context<Settings>) -> Option<String> {
        let read = Listed::of(cx);
        if !read.list().listed.contains(&at.machine) {
            if let Some(client) = Daemons::global(cx).client() {
                client.connect(at.machine);
            }
            self.waiting = Some((Waiting::Removal(at), at.machine));
            return Some("Checking with the machine…".to_owned());
        }
        let removal = read.removal(at)?;
        self.asking = Some(ProjectRow::Remove(at));
        cx.emit(Ask::Confirm(Confirmation::new(removal.question, removal.says, ["Cancel", "Remove"])));
        None
    }

    pub fn forget_asked(&mut self) {
        self.asking = None;
        if let Some(workflows) = &mut self.workflows {
            workflows.forget_asked();
        }
    }

    /// The user went on with what was asked.
    pub fn confirmed(&mut self, cursor: &mut Option<Act>, cx: &mut Context<Settings>) -> Option<String> {
        if let Some(page) = &mut self.workflows
            && let Some(row) = page.confirming()
        {
            return page.step(row, &held(cx), cursor, cx).1;
        }
        let asked = self.asking.take()?;
        let Some(client) = Daemons::global(cx).client() else {
            return Some("Not changed, as the daemon could not be reached.".to_owned());
        };
        match asked {
            ProjectRow::Remove(at) => {
                let named = Listed::of(cx).removal(at).map(|removal| removal.named).unwrap_or_default();
                self.removals.push((client.remove_project(at), named));
            }
            ProjectRow::MakeHome { of, to } => {
                let read = Listed::of(cx);
                let can = read.snapshot().roster().hosts_projects(to.machine)
                    && read.snapshot().group_of(of).is_some_and(|key| read.snapshot().group_of(to) == Some(key));
                if !can {
                    return Some("This checkout is no longer available.".to_owned());
                }
                self.preferring.push(client.prefer_checkout(to));
            }
            _ => {}
        }
        None
    }

    /// What the list or the links moved, which what waits on a machine, and what is typed, follow.
    pub fn moved(&mut self, cx: &mut Context<Settings>) -> Option<String> {
        if let Some(environment) = &mut self.environment
            && environment.lost(cx)
        {
            return Some("Connection lost. Reopen this checkout after reconnecting.".to_owned());
        }
        let (waiting, machine) = self.waiting?;
        let read = Listed::of(cx);
        let listed = read.list().listed.contains(&machine);
        let snapshot = read.snapshot();
        if !listed && snapshot.up(machine) && snapshot.roster().has(machine) {
            return None;
        }
        self.waiting = None;
        match waiting {
            Waiting::Defaults(at) => {
                cx.emit(Ask::PutUp(Opening::Defaults(at)));
                None
            }
            Waiting::Removal(at) if listed => self.ask_removal(at, cx),
            Waiting::Removal(_) => Some("Machine unavailable. Nothing was removed.".to_owned()),
        }
    }

    /// What came of something the page asked, where it asked it. Says what to say.
    pub fn answered(&mut self, ticket: Ticket, outcome: &Outcome, cx: &mut Context<Settings>) -> Option<String> {
        if let Some(environment) = &mut self.environment
            && let Some(said) = environment.answered(ticket, outcome)
        {
            return said;
        }
        if let Some(at) = self.saving.iter().position(|asked| *asked == ticket) {
            self.saving.remove(at);
            return refused(outcome).map(|reason| format!("Cannot keep its setup command: {reason}"));
        }
        if let Some(at) = self.preferring.iter().position(|asked| *asked == ticket) {
            self.preferring.remove(at);
            return match outcome {
                Outcome::Response(Response::Refused(reason)) => Some(one_line(reason)),
                Outcome::Dropped | Outcome::NotSent(_) => {
                    Some("Connection lost. Check the preferred machine when the hub reconnects.".to_owned())
                }
                _ => None,
            };
        }
        let at = self.removals.iter().position(|(asked, _)| *asked == ticket)?;
        let (_, named) = self.removals.remove(at);
        let said = match outcome {
            Outcome::Response(Response::Project(ProjectResponse::Removed)) => {
                cx.emit(Ask::Say(Word::Say(SaidIn::List(Tone::Muted), format!("Removed {named}."))));
                return None;
            }
            Outcome::Dropped | Outcome::NotSent(_) => {
                cx.emit(Ask::Say(Word::Say(SaidIn::List(Tone::Error), REMOVE_DROPPED.to_owned())));
                return None;
            }
            Outcome::Response(Response::Refused(reason)) => format!("Cannot remove it: {}", one_line(reason)),
            _ => return None,
        };
        cx.emit(Ask::Say(Word::Say(SaidIn::List(Tone::Error), said.clone())));
        Some(said)
    }
}
