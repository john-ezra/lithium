mod adding;
mod configuration;
mod display;
mod environment;
mod lists;
mod logins;
use logins::SigningIn;
pub(crate) use logins::hosts;
mod navigation;
mod scope;
pub(crate) use scope::MachinePicker;
mod updates;
mod workflows;
use adding::Add;
use configuration::AgentSettings;
use environment::{Edit, Environment};
use lithium_client::settings::configuration::Action as ConfigAction;
use workflows::Workflows;

use crate::click::{Clicks, PointerAction, RowClick};
use crate::confirm::Confirm;
use crate::dialog;
use crate::dialogs::{Dialog, DialogOpen, DialogOutcome, DialogSurroundings};
use crate::feature::{Answer, Ask, Context, Feature, Listed, Model, SaidIn};
use crate::fit::{cut_end, one_line, pre_wrapped, shown_reason, wrapped};
use crate::frame::Room;
use crate::home::Preferences;
use crate::keys::press;
use crate::keys_line::KeysLine;
use crate::list::{List, REMOVE_DROPPED};
use crate::notify;
use crate::sidebar::{self, Sidebar};
use crate::theme;
use crate::window::Window;
pub use configuration::Configuring;
use lithium_client::daemons::{Daemons, NotSent, Ticket, WriterOffer};
use lithium_client::data::{Account, AccountChange, RuntimeMode};
use lithium_client::data::{PreferenceAction, Profile, Values};
use lithium_client::keys::{Command, DialogKind, Hint};
use lithium_client::listing::By;
use lithium_client::machine::{Machine, ProjectAt, ThreadAt};
use lithium_client::models::Catalog;
use lithium_client::response::Response;
use lithium_client::response::agent::AgentResponse;
use lithium_client::response::project::ProjectResponse;
pub use lithium_client::settings::projects::ProjectHeld;
use lithium_client::settings::projects::{self, ProjectRow};
use lithium_client::settings::workflows::WorkflowRow;
use lithium_client::settings::{self, Choice, Fit, General, Scope, Stop};
pub use lithium_client::settings::{Apart, Host, Section, in_force};
use opentui::input::{KeyEvent, KeyEventKind};
use opentui::native::WrapMode;
use opentui::prelude::*;
use std::collections::HashMap;
pub use updates::Releasing;
use updates::{Manage, Updates};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// A row of a page every app draws alike.
    Chose(Choice),
    Open(ProjectAt),
    Notify(notify::Mode),
    /// Which machines are checked for updates as the interface opens.
    StartupCheck(Scope),
    Manage(Manage),
    Configure(ConfigAction),
    Project(ProjectAt),
    Setup(ProjectAt),
    Environment(Edit),
    Workflow(WorkflowRow),
    Adding(Add),
    /// Choose the preferred checkout for new threads.
    Home(ProjectAt),
    /// Chosen only once its question is answered.
    Remove(ProjectAt),
    /// As [`Act::Home`] names the project, with the folder on the machine chosen. Chosen only once its question is
    /// answered.
    MakeHome {
        of: ProjectAt,
        to: ProjectAt,
    },
}

impl From<ConfigAction> for Act {
    fn from(action: ConfigAction) -> Self {
        Act::Configure(action)
    }
}

impl From<Manage> for Act {
    fn from(manage: Manage) -> Self {
        Act::Manage(manage)
    }
}

impl From<Choice> for Act {
    fn from(choice: Choice) -> Self {
        Act::Chose(choice)
    }
}

impl From<ProjectRow> for Act {
    fn from(row: ProjectRow) -> Self {
        match row {
            ProjectRow::Defaults(at) => Act::Project(at),
            ProjectRow::Setup(at) => Act::Setup(at),
            ProjectRow::Environment(at) => Act::Environment(Edit::Open(at)),
            ProjectRow::Workflows(at) => Act::Workflow(WorkflowRow::Open(at)),
            ProjectRow::Home(at) => Act::Home(at),
            ProjectRow::Add(at) => Act::Adding(Add::Open(at)),
            ProjectRow::Remove(at) => Act::Remove(at),
            ProjectRow::MakeHome { of, to } => Act::MakeHome { of, to },
        }
    }
}

impl From<Edit> for Act {
    fn from(edit: Edit) -> Self {
        Act::Environment(edit)
    }
}

impl From<WorkflowRow> for Act {
    fn from(row: WorkflowRow) -> Self {
        Act::Workflow(row)
    }
}

impl From<Add> for Act {
    fn from(add: Add) -> Self {
        Act::Adding(add)
    }
}

impl Act {
    fn confirmation(self) -> Option<&'static str> {
        match self {
            Self::Remove(at) => ProjectRow::Remove(at).confirmation(),
            Self::MakeHome { of, to } => ProjectRow::MakeHome { of, to }.confirmation(),
            Self::Manage(Manage::Install(_)) => Some("Update"),
            Self::Configure(action) => action.confirmation(),
            Self::Workflow(row) => row.confirmation(),
            _ => None,
        }
    }

    fn preference(self, group_defaults: bool, presets: &[String]) -> Option<PreferenceAction> {
        match self {
            Act::Chose(choice) => choice.preference(group_defaults, presets),
            _ => None,
        }
    }

    fn does(self) -> &'static str {
        match self {
            Act::Chose(choice) => choice.does(),
            Act::Manage(action) => action.verb(),
            Act::Open(_) => "open",
            Act::Configure(action) if action.turns_page() => "open",
            Act::Notify(_) | Act::StartupCheck(_) | Act::Configure(_) | Act::MakeHome { .. } => "choose",
            Act::Environment(_) | Act::Adding(_) | Act::Project(_) | Act::Setup(_) | Act::Home(_) => "open",
            Act::Workflow(row) => row.does(),
            Act::Remove(_) => "remove",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum SettingsChoice {
    Close,
    Show(Apart),
    Act(Act),
    /// The key is the search's, which takes what is typed.
    Typed,
}

pub struct SettingsValues {
    /// The machine whose daemon holds what is not a project's.
    pub on: Machine,
    pub models: Catalog,
    pub local: Option<String>,
    pub theme: theme::ThemeChoice,
    pub themes: Vec<theme::ThemeChoice>,
    pub notify: notify::Mode,
    pub threads_by: By,
    pub preferences: Option<Box<Profile>>,
    pub presets: Vec<String>,
    /// The value in force of each shared preference.
    pub in_force: Values,
    pub startup_check: Scope,
    pub providers: Vec<Host>,
    pub writer: Option<WriterOffer>,
    pub mode: RuntimeMode,
    pub agents_start_fast: bool,
    pub keep_awake: Option<bool>,
    pub remove_worktrees_on_archive: Option<bool>,
    pub projects: Vec<ProjectHeld>,
}

type Mark = settings::Mark<Act>;
type Line = settings::Line<Act>;

enum PendingProject {
    Defaults(ProjectAt),
    Removal(Asking),
}

struct Asking {
    act: Act,
    choice: Confirm,
}

pub struct Settings {
    pub view: View,
    title: Text,
    scope: MachinePicker,
    pub navigation: Sidebar<Mark>,
    detail: Option<ProjectAt>,
    positions: Vec<(Act, usize)>,
    rows: View,
    notice: Text,
    keys: Text,
    pub named: KeysLine,
    pub updates: Updates,
    pub configuration: AgentSettings,
    environment: Option<Environment>,
    workflows: Option<Workflows>,
    adding: adding::Kept,
    page: Option<Section>,
    /// The row marked while no page shows, the first row where none is.
    at: Option<Mark>,
    cursor: Option<Act>,
    /// The project whose preferred checkout is being chosen.
    homing: Option<ProjectAt>,
    asking: Option<Asking>,
    /// What the notice says while no question is asked, until the next key.
    said: Option<String>,
    /// Each row that takes a key, as last drawn.
    stops: Vec<Stop<Act>>,
    /// The page beside the sidebar can also be opened by clicking one of its controls.
    preview_stops: Vec<Stop<Act>>,
    /// A link clicked beside a search result can point to another topic on that same machine.
    preview_link: Option<Mark>,
    /// Each row that cannot be chosen now, with why, as last drawn.
    refused: Vec<(Act, String)>,
    window: Window<Mark>,
    room: Room,
    /// Whether the projects list had the keys as Settings opened, which it gives them back to.
    from_list: bool,
    /// The tickets the removals asked are answered under, with the name each project shows by.
    removals: Vec<(Ticket, String)>,
    provider_requests: Vec<(Ticket, Act)>,
    sign_ins: settings::SignIns<Ticket>,
    logins: settings::logins::Logins<Ticket>,
    pending_project: Option<(PendingProject, Machine)>,
    /// The name is retained if the machine leaves the group while its page is open.
    remote: Option<(Machine, String)>,
    /// A search result returns directly to the query that found it.
    searched: Option<Section>,
    /// A sign-in opened from the group's account overview returns to the same machine there.
    from_accounts: Option<Machine>,
    open: Option<Mark>,
    before_switch: Option<Act>,
    /// A separate editor temporarily covered by the machine selector.
    switching: Option<(Choice, Option<Section>)>,
    preference_request: Option<Ticket>,
    refreshed: HashMap<Machine, Result<(), String>>,
    preferences: Preferences,
}

impl Settings {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let scope = MachinePicker::new(app, clicks);
        let navigation = Sidebar::new(app, clicks, &named, "Settings", settings::SEARCH_ASKS);
        let rows = View::new(app).column().overflow(Overflow::Hidden);
        let notice = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let body = View::new(app).column().grow(1.0).child(&rows.grow(1.0)).child(&notice);
        let view = dialog::content(app, &title, Some(&scope.label), &body, &keys);
        named.clicked_in(&keys);
        let window = Window::over(clicks, &view);
        Self {
            view,
            title,
            navigation,
            scope,
            detail: None,
            positions: Vec::new(),
            rows,
            notice,
            keys,
            named,
            updates: Updates::default(),
            configuration: AgentSettings::default(),
            environment: None,
            workflows: None,
            adding: Default::default(),
            page: None,
            at: None,
            cursor: None,
            homing: None,
            asking: None,
            said: None,
            stops: Vec::new(),
            preview_stops: Vec::new(),
            preview_link: None,
            refused: Vec::new(),
            window,
            room: room.clone(),
            from_list: false,
            removals: Vec::new(),
            provider_requests: Vec::new(),
            sign_ins: Default::default(),
            logins: Default::default(),
            pending_project: None,
            remote: None,
            searched: None,
            from_accounts: None,
            open: None,
            before_switch: None,
            switching: None,
            preference_request: None,
            refreshed: Default::default(),
            preferences: Preferences::default(),
        }
    }

    /// At the project's own rows, the mark on the first, which chooses what its new threads start on.
    pub fn open_project(&mut self, project: ProjectAt, from_list: bool) {
        self.open(Section::Projects, from_list);
        self.enter(Section::Projects);
        self.choose(Act::Project(project));
    }

    pub fn open(&mut self, at: Section, from_list: bool) {
        self.from_list = from_list;
        self.refreshed.clear();
        self.pending_project = None;
        self.configuration = AgentSettings::default();
        self.environment = None;
        self.workflows = None;
        self.remote = None;
        self.from_accounts = None;
        self.searched = None;
        self.at = Some(Mark::Section(at.root(None)));
        self.asking = None;
        self.said = None;
        self.navigation.input.set_value("");
        self.navigation.window.to_first();
        self.reset_page();
    }

    pub fn on_typed(&self, mut typed: impl FnMut(&mut Cx<'_>) + 'static) {
        self.navigation.input.on_change(move |cx, _| typed(cx));
    }

    /// What the search lists has changed, so its first row is marked.
    pub fn typed(&mut self) {
        self.at = None;
        self.navigation.window.to_first();
    }

    pub fn disconnected(&mut self, machine: Machine) {
        self.sign_ins.disconnected(machine);
    }

    fn reset_page(&mut self) {
        self.sign_ins.hide();
        self.logins = Default::default();
        self.page = None;
        self.detail = None;
        self.homing = None;
        self.cursor = None;
        self.positions.clear();
        self.open = None;
        self.before_switch = None;
        self.preview_link = None;
        self.switching = None;
        self.window.to_first();
    }

    fn forward(&mut self, act: Act) {
        self.positions.retain(|(from, _)| *from != act);
        self.positions.push((act, self.window.start()));
        self.window.to_first();
        self.cursor = None;
    }

    fn return_to(&mut self, act: Act) {
        self.cursor = Some(act);
        if let Some(at) = self.positions.iter().position(|(from, _)| *from == act) {
            self.window.restore(self.positions[at].1);
            self.positions.truncate(at);
        } else {
            self.window.to_first();
        }
    }

    pub fn choose(&mut self, act: Act) {
        self.cursor = Some(act);
    }

    pub fn opened_from_list(&self) -> bool {
        self.from_list
    }

    /// What the screen does once Settings has taken a key, or been opened at a section.
    pub fn chose(&self, chosen: Option<SettingsChoice>) -> DialogOutcome {
        match chosen {
            Some(SettingsChoice::Close) if self.from_list => DialogOutcome::List,
            Some(SettingsChoice::Close) => DialogOutcome::Close,
            Some(SettingsChoice::Show(apart)) => DialogOutcome::Apart(apart),
            Some(SettingsChoice::Act(act)) => DialogOutcome::Act(act),
            Some(SettingsChoice::Typed) => DialogOutcome::Passed,
            None => DialogOutcome::Took,
        }
    }

    /// Whether the updates are on screen, with nothing half done in them.
    pub fn shows_updates(&self) -> bool {
        self.page == Some(Section::Updates) && self.asking.is_none()
    }

    pub fn in_archive(&self) -> bool {
        self.page == Some(Section::Archive)
    }

    pub fn archived_thread(&self) -> Option<ThreadAt> {
        let Act::Chose(Choice::Archived(at, _)) = self.cursor? else { return None };
        self.in_archive().then_some(at)
    }

    pub fn archive_menu(&mut self, row: RowClick) -> bool {
        if !self.in_archive() || self.open.is_some() {
            return false;
        }
        let Some(mark) = self.window.pointed(row).and_then(|at| settings::dropdown(&self.stops, at)) else {
            return false;
        };
        self.open = Some(mark);
        self.put(mark);
        true
    }

    pub fn tell(&mut self, said: &str) {
        self.said = Some(said.to_owned());
    }

    fn key(&mut self, key: &KeyEvent, back: bool, model: &Model) -> Option<SettingsChoice> {
        if key.kind == KeyEventKind::Release
            || key.kind == KeyEventKind::Repeat
                && (self.asking.is_some()
                    || key.matches("enter")
                    || self.environment.is_some() && key.matches("ctrl+s"))
        {
            return None;
        }
        self.said = None;
        self.pending_project = None;
        if let Some(open) = self.open {
            if back || key.matches("escape") {
                self.open = None;
                self.put(open);
                if let Some(previous) = self.before_switch.take() {
                    self.cursor = Some(previous);
                }
                return self.resume_editor();
            }
            if key.matches("enter") {
                self.open = None;
            }
        }
        if let Some(editor) = &mut self.environment {
            if let Some(edit) = environment::key(editor, key, back, self.cursor) {
                return Some(SettingsChoice::Act(Act::Environment(edit)));
            }
            if editor.typing() {
                if key.matches("up") || key.matches("down") {
                    self.window.scroll(if key.matches("up") { -1 } else { 1 });
                }
                return None;
            }
        }
        if self.asking.is_none()
            && let Some(page) = &mut self.workflows
        {
            if let Some(row) = page.key(&press(key), back) {
                return Some(SettingsChoice::Act(Act::Workflow(row)));
            }
            if page.reading().is_some() {
                let whole = self.window.count().max(1) as isize;
                let scrolled = [("up", -1), ("down", 1), ("pageup", -whole), ("pagedown", whole)];
                if let Some((_, by)) = scrolled.into_iter().find(|(name, _)| key.matches(*name)) {
                    self.window.scroll(by);
                }
                return None;
            }
            if page.typing() {
                return None;
            }
        }
        if let Some(page) = self.adding.page_mut() {
            if let Some(add) = page.key(&press(key), back) {
                return Some(SettingsChoice::Act(Act::Adding(add)));
            }
            if page.typing() {
                return None;
            }
        }
        if self.configuration.input.is_some() {
            return configuration::typed(&mut self.configuration.input, key, back);
        }
        if self.page.is_some_and(Section::is_configuration)
            && self.asking.is_none()
            && (back || key.matches("escape"))
            && let Some(went) = self.configuration.back()
        {
            self.return_to(Act::Configure(went.mark));
            return went.reopen.then_some(SettingsChoice::Act(Act::Configure(ConfigAction::Open)));
        }
        if self.page.is_some_and(Section::is_configuration)
            && self.configuration.reading()
            && (key.matches("up") || key.matches("down"))
        {
            self.window.scroll(if key.matches("up") { -1 } else { 1 });
            return None;
        }
        if self.page.is_some_and(Section::is_configuration) && self.configuration.reading_only() {
            return None;
        }
        if let Some(asking) = &mut self.asking {
            if matches!(asking.act, Act::Manage(Manage::Install(_)))
                && (key.matches("pageup") || key.matches("pagedown"))
            {
                let page = usize::from(self.room.height()).saturating_sub(2 + self.named.rows()).max(1) as isize;
                self.window.scroll(if key.matches("pageup") { -page } else { page });
                return None;
            }
            let answer = asking.choice.key(key)?;
            let asking = self.asking.take()?;
            return (answer == 1).then_some(SettingsChoice::Act(asking.act));
        }
        let down = match () {
            () if back => return Some(SettingsChoice::Close),
            () if key.matches("escape") => {
                if let Some(project) = self.homing.take() {
                    self.return_to(Act::Home(project));
                    return None;
                }
                if let Some(detail) = self.detail.take() {
                    self.sign_ins.hide();
                    self.return_to(Act::Open(detail));
                    return None;
                }
                return match self.page {
                    // What the page alone chooses ends with it, so that a search reads each page as it opens.
                    Some(_) => {
                        self.back();
                        None
                    }
                    // Escape first clears what is typed.
                    None if !self.navigation.input.value().is_empty() => {
                        self.navigation.input.set_value("");
                        self.typed();
                        None
                    }
                    None => Some(SettingsChoice::Close),
                };
            }
            () if key.matches("enter") => {
                if self.stops.is_empty() {
                    return None;
                }
                if let Some(link) = self.preview_link.take() {
                    return self.activate(link, model);
                }
                let mark = self.mark()?;
                if let Some(current) = settings::dropdown(&self.stops, mark) {
                    self.open = Some(current);
                    self.put(current);
                    return None;
                }
                return match mark {
                    Mark::Section(_) | Mark::Setting(..) => self.activate(mark, model),
                    Mark::Act(Act::Chose(Choice::Open(page))) => self.visit(page),
                    Mark::Act(Act::Chose(Choice::On(machine, page))) => {
                        if self.page == Some(Section::AllAccounts) {
                            self.from_accounts = Some(machine);
                        }
                        self.select(machine, model);
                        self.visit(page)
                    }
                    Mark::Act(Act::Chose(Choice::Remote(machine))) => self.change_machine(machine, model),
                    Mark::Act(act @ Act::Open(item)) => {
                        self.forward(act);
                        self.detail = Some(item);
                        None
                    }
                    Mark::Act(act @ Act::Home(project)) => {
                        self.forward(act);
                        self.homing = Some(project);
                        None
                    }
                    Mark::Act(act) if let Some(label) = act.confirmation() => {
                        let refused = self.refused.iter().find(|(refused, _)| *refused == act);
                        match refused.map(|(_, why)| why.clone()) {
                            Some(why) => self.tell(&why),
                            None => {
                                match act {
                                    Act::Manage(Manage::Install(only)) => {
                                        self.updates.select(only);
                                        self.window.to_first();
                                    }
                                    Act::Configure(action) => self.configuration.asking(action),
                                    _ => {}
                                }
                                self.asking = Some(Asking { act, choice: Confirm::new("Cancel", label) });
                            }
                        }
                        None
                    }
                    Mark::Act(act) => {
                        if matches!(act, Act::Configure(action) if action.turns_page()) {
                            self.forward(act);
                        }
                        if matches!(act, Act::Chose(choice) if choice.leaves())
                            && let Some(stays) = settings::stepped(&self.stops, Some(Mark::Act(act)), -1)
                        {
                            self.put(stays);
                        }
                        Some(SettingsChoice::Act(act))
                    }
                };
            }
            () if key.matches("up") => -1,
            () if key.matches("down") => 1,
            () if self.in_archive() && self.open.is_none() && (key.matches("pageup") || key.matches("pagedown")) => {
                let page = self.window.count().max(1) as isize;
                if key.matches("pageup") { -page } else { page }
            }
            () if self.page.is_none() => return Some(SettingsChoice::Typed),
            () if key.matches("m") && self.open.is_none() && self.switchable() => {
                self.before_switch = self.cursor;
                self.open_switcher(self.remote()?);
                return None;
            }
            () => return None,
        };
        self.put(settings::stepped(&self.stops, self.mark(), down)?);
        None
    }

    fn switchable(&self) -> bool {
        self.remote.is_some()
            && self.page.is_some()
            && self.asking.is_none()
            && !self.has_input()
            && self.positions.is_empty()
    }

    /// Whether a key can reach the mark among what was last drawn.
    fn stops(&self, mark: Mark) -> bool {
        self.stops.iter().any(|stop| stop.holds(mark))
    }

    fn mark(&self) -> Option<Mark> {
        match self.page {
            None => self.at,
            Some(_) => self.cursor.map(Mark::Act),
        }
    }

    fn put(&mut self, mark: Mark) {
        match mark {
            Mark::Section(_) | Mark::Setting(..) => self.at = Some(mark),
            Mark::Act(act) => self.cursor = Some(act),
        }
    }

    fn page_lines(&self, app: &App, held: &SettingsValues, inside: usize, page: Section, indexing: bool) -> Vec<Line> {
        let mut lines = Vec::new();
        let fit = TerminalFit { app, inside };
        match page {
            Section::Local | Section::Remote | Section::Group => {
                lines = settings::overview(page, self.displayed_remote(), &held.providers, &fit);
            }
            Section::General | Section::Defaults => {
                let modes = notify::Mode::ALL;
                let notifications = vec![Line::values(
                    "Thread notifications",
                    modes.map(|mode| (Mark::Act(Act::Notify(mode)), mode.label().to_owned())).into(),
                    modes.iter().position(|mode| *mode == held.notify),
                )];
                let page = General {
                    theme: held.theme,
                    themes: &held.themes,
                    notifications,
                    threads_by: held.threads_by,
                    profile: held.preferences.as_deref(),
                    presets: &held.presets,
                    group_defaults: page == Section::Defaults,
                    in_force: held.in_force,
                };
                lines = settings::general(page, &fit);
            }
            Section::Configuration | Section::Library => {
                lines = self.configuration.lines(&fit, &held.providers);
                if let Some(input) = &self.configuration.input {
                    lines.extend(wrapped(app, &format!("{}▏", input.path), inside).into_iter().map(Line::Said));
                }
            }
            Section::Updates => {
                lines = self.updates.lines(&fit, (held.startup_check, Act::StartupCheck));
            }
            Section::Accounts | Section::Threads
                if !self.logins.showing()
                    && let Some(unavailable) = settings::unavailable(held.on, &held.providers) =>
            {
                lines = unavailable
            }
            Section::Accounts => lines = self.logins.lines(&held.providers, &self.sign_ins, &fit),
            Section::AllAccounts => lines = self.logins.overview(&held.providers, &fit),
            Section::Providers => lines = self.providers(held, &fit),
            Section::Threads => {
                lines = settings::threads(
                    held.mode,
                    held.agents_start_fast,
                    held.keep_awake,
                    held.remove_worktrees_on_archive,
                    &fit,
                )
            }
            Section::Projects if let Some(homing) = self.homing => {
                if let Some(project) = projects::homing(&held.projects, homing) {
                    lines = projects::homes(project);
                }
            }
            Section::Projects => lines = self.projects(held, &fit, indexing),
            // Sections shown in a view apart never open here.
            _ => {}
        }
        if page != Section::Remote
            && self.switchable()
            && let Some(machine) = self.remote()
        {
            lines.insert(0, settings::switcher(machine, &held.providers, &fit));
        }
        lines
    }
}

/// A name on one line of the terminal, and a reason over as many as fit `inside` columns.
pub(crate) struct TerminalFit<'a> {
    pub(crate) app: &'a App,
    pub(crate) inside: usize,
}

impl Fit for TerminalFit<'_> {
    fn one_line(&self, text: &str) -> String {
        one_line(self.app, text)
    }

    fn wrapped(&self, text: &str) -> Vec<String> {
        wrapped(self.app, text, self.inside)
    }

    fn pre_wrapped(&self, text: &str) -> Vec<String> {
        pre_wrapped(self.app, text, self.inside)
    }

    fn cut_name(&self, name: &str) -> String {
        cut_end(self.app, name, (self.inside / 3).max(12))
    }
}

impl Dialog for Settings {
    fn has_input(&self) -> bool {
        self.logins.showing()
            || self.configuration.input.is_some()
            || self.environment.as_ref().is_some_and(Environment::editing)
            || self.workflows.as_ref().is_some_and(Workflows::typing)
            || self.adding.page().is_some_and(|page| page.typing())
    }

    fn hidden(&mut self, _: &App, around: &mut dyn DialogSurroundings) {
        self.sign_ins.hide();
        self.logins.close(&mut SigningIn(around));
        self.rows.clear();
        self.close_environment(around);
        self.close_workflows(around);
        self.close_adding(around);
    }

    fn view(&self) -> &View {
        &self.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        let mut hints = self.named.all();
        if self.in_archive() && self.open.is_none()
            || self.asking.as_ref().is_some_and(|asking| matches!(asking.act, Act::Manage(Manage::Install(_))))
        {
            hints.push(Hint::own("pgup pgdn", "scroll"));
        }
        ("Here, in Settings", hints)
    }

    fn opened_by(&self) -> Option<Command> {
        self.asking.is_none().then_some(Command::Settings)
    }

    fn shown(&mut self, app: &App, around: &mut dyn DialogSurroundings) {
        self.view.visible(true);
        Dialog::draw(self, app, around);
    }

    fn shown_again(&mut self, _: &App) {
        if let Some(asking) = &mut self.asking {
            asking.choice.reset();
        }
    }

    fn key(&mut self, app: &App, key: &KeyEvent, back: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        if self.logins.showing() {
            if key.kind != KeyEventKind::Release {
                if key.matches("pageup") || key.matches("pagedown") {
                    self.window.scroll(if key.matches("pageup") { -5 } else { 5 });
                } else {
                    let from_chat = self.logins.from_chat();
                    self.logins.key(&press(key), &mut SigningIn(around));
                    if from_chat && !self.logins.showing() {
                        return DialogOutcome::Close;
                    }
                }
            }
            return DialogOutcome::Took;
        }
        let choice = Settings::key(self, key, back, &around.model());
        if let Some(Act::Remove(project)) = self.asking.as_ref().map(|asking| asking.act)
            && !around.list().has_listed(project.machine)
            && let Some(asking) = self.asking.take()
        {
            around.daemons().connect(project.machine);
            self.pending_project = Some((PendingProject::Removal(asking), project.machine));
            self.tell("Checking with the machine…");
            return DialogOutcome::Took;
        }
        if let Some(SettingsChoice::Act(act)) = &choice
            && let Some(group) = around.daemons().machines_listed().filter(|group| group.preferences.is_some())
            && let Some(action) = act.preference(self.page == Some(Section::Defaults), &group.presets)
        {
            if self.preference_request.is_none() {
                let ticket = around.daemons().preferences(None, action);
                around.hear(ticket);
                self.preference_request = Some(ticket);
            }
            return DialogOutcome::Took;
        }
        match choice {
            Some(SettingsChoice::Act(Act::Chose(Choice::KeepAwake(enabled)))) => {
                self.thread_setting(around, enabled, Daemons::set_keep_awake)
            }
            Some(SettingsChoice::Act(Act::Chose(Choice::RemoveWorktreesOnArchive(enabled)))) => {
                self.thread_setting(around, enabled, Daemons::set_remove_worktrees_on_archive)
            }
            Some(SettingsChoice::Act(Act::Chose(Choice::Archived(at, command)))) => {
                around.queue(Ask::Archived(at, command));
                DialogOutcome::Took
            }
            Some(SettingsChoice::Act(Act::Chose(Choice::Login(action)))) => {
                self.sign_ins.hide();
                let providers = around.held(app, self.target()).providers;
                self.logins.act(action, &providers, &mut SigningIn(around));
                if self.logins.showing() {
                    self.window.to_first();
                }
                DialogOutcome::Took
            }
            Some(SettingsChoice::Act(Act::Environment(edit))) => {
                self.edit_environment(edit, around);
                DialogOutcome::Took
            }
            Some(SettingsChoice::Act(Act::Workflow(row))) => {
                self.workflow(row, around);
                DialogOutcome::Took
            }
            Some(SettingsChoice::Act(Act::Adding(add))) => {
                self.add(app, add, around);
                DialogOutcome::Took
            }
            Some(SettingsChoice::Act(
                act @ Act::Chose(
                    Choice::Provider(machine, _) | Choice::ShowAccounts(machine, _) | Choice::RefreshProviders(machine),
                ),
            )) => {
                if key.kind != KeyEventKind::Repeat && !self.provider_pending(act) {
                    self.provider_action(machine, act, around);
                }
                DialogOutcome::Took
            }
            Some(SettingsChoice::Act(Act::Remove(project))) => {
                let named = around.list().named(app, project);
                self.remove(project, named, around);
                DialogOutcome::Took
            }
            Some(SettingsChoice::Act(Act::MakeHome { of, to })) => {
                self.make_home(of, to, around);
                DialogOutcome::Took
            }
            chosen => self.chose(chosen),
        }
    }

    fn paste(&mut self, _app: &App, text: &str, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        if self.logins.showing() {
            self.logins.input(text.as_bytes().to_vec(), &mut SigningIn(around));
        } else if let Some(editor) = &mut self.environment {
            editor.paste(text);
        } else if let Some(page) = &mut self.workflows {
            page.paste(text);
        } else if let Some(page) = self.adding.page_mut() {
            page.paste(text);
        } else if let Some(input) = &mut self.configuration.input {
            input.path.extend(text.chars().filter(|c| !c.is_control()));
        }
        DialogOutcome::Took
    }

    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        if self.asking.is_some()
            || self.environment.as_ref().is_some_and(Environment::typing)
            || self.workflows.as_ref().is_some_and(Workflows::typing)
            || self.adding.page().is_some_and(|page| page.typing())
        {
            return None;
        }
        let mark = self.window.pointed(row)?;
        if self.open.is_some() && !self.stops(mark) {
            return crate::keys::key_named("escape").map(PointerAction::Press);
        }
        if mark == Mark::Act(Act::Chose(Choice::Login(settings::logins::Action::Browser))) {
            return crate::keys::key_named("ctrl+o").map(PointerAction::Press);
        }
        if self.page.is_none() {
            let Some(Mark::Section(section) | Mark::Setting(section, _)) = self.at else { return None };
            if !self.navigation.input.value().is_empty()
                && let Mark::Act(Act::Chose(choice @ (Choice::Open(_) | Choice::Proxies(_) | Choice::Remote(_)))) = mark
            {
                let link = match (self.displayed_remote(), choice) {
                    (Some(machine), Choice::Open(topic)) => Choice::On(machine, topic),
                    _ => choice,
                };
                self.preview_link = Some(Mark::Setting(section, Act::Chose(link)));
                return Some(PointerAction::enter());
            }
            // A press on a row of the preview acts on that row of its page.
            self.stops = std::mem::take(&mut self.preview_stops);
            self.searched = (!self.navigation.input.value().is_empty()).then_some(section);
            self.page = Some(section);
        }
        self.put(mark);
        Some(PointerAction::enter())
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        if self.page.is_none() {
            self.remote = None;
        }
        let mut held = around.held(app, self.target());
        self.adding.follow(&mut held.projects);
        Settings::draw(self, app, &held, around.list());
    }
}

impl Settings {
    pub fn wait_for_defaults(&mut self, project: ProjectAt, machine: Machine) {
        self.pending_project = Some((PendingProject::Defaults(project), machine));
        self.tell("Connecting…");
    }

    fn provider_pending(&self, act: Act) -> bool {
        self.provider_requests.iter().any(|(_, pending)| *pending == act)
    }

    fn thread_setting(
        &mut self,
        around: &mut dyn DialogSurroundings,
        enabled: bool,
        set: fn(&Daemons, Machine, bool) -> Result<Ticket, NotSent>,
    ) -> DialogOutcome {
        if self.preference_request.is_none() {
            match set(around.daemons(), self.target(), enabled) {
                Ok(ticket) => {
                    around.hear(ticket);
                    self.preference_request = Some(ticket);
                }
                Err(_) => self.tell("Cannot reach this machine."),
            }
        }
        DialogOutcome::Took
    }

    fn provider_action(&mut self, machine: Machine, act: Act, cx: &mut dyn DialogSurroundings) {
        let sent = match act {
            Act::Chose(Choice::ShowAccounts(_, reveal)) => {
                if let Some(offer) = cx.model().offered(machine).filter(|_| cx.up(machine)) {
                    let ask = |asked| reveal_asked(cx, machine, asked);
                    self.sign_ins.toggle(machine, reveal, &offer.accounts, &offer.proxies, ask);
                }
                return;
            }
            Act::Chose(Choice::Provider(_, index)) => {
                let account = cx
                    .model()
                    .offered(machine)
                    .and_then(|offer| offer.accounts.into_iter().filter(Account::is_first).nth(index));
                let Some(account) = account.filter(|_| cx.up(machine)) else {
                    return self.tell("Cannot reach this machine.");
                };
                let change =
                    AccountChange::SetProviderEnabled { provider: account.provider, enabled: !account.enabled };
                cx.daemons().change_account(machine, change)
            }
            Act::Chose(Choice::RefreshProviders(_)) => cx.daemons().refresh_providers(machine),
            _ => return,
        };
        self.refreshed.remove(&machine);
        match sent {
            Ok(ticket) => {
                if matches!(act, Act::Chose(Choice::RefreshProviders(_))) {
                    self.sign_ins.refreshing(machine, ticket);
                }
                cx.hear(ticket);
                self.provider_requests.push((ticket, act));
            }
            Err(_) => self.tell("Cannot reach this machine."),
        }
    }

    fn remove(&mut self, project: ProjectAt, named: String, cx: &mut dyn Context) {
        match cx.remove_project(project) {
            Some(ticket) => self.removals.push((ticket, named)),
            None => self.tell("Not removed, as the daemon could not be reached."),
        }
    }

    fn make_home(&mut self, of: ProjectAt, to: ProjectAt, around: &mut dyn DialogSurroundings) {
        if !around.list().can_prefer(of, to) {
            return self.tell("This checkout is no longer available.");
        }
        self.homing = None;
        self.return_to(Act::Home(of));
        if let Err(why) = self.preferences.choose(to, around) {
            self.tell(why);
        }
    }
}

/// Settings opens over the page, and over the projects list where that has the keys, which it gives back on closing.
impl Feature for Settings {
    fn available(&self, _: &App, command: Command, model: &Model) -> bool {
        match command {
            Command::Archive | Command::Delete => self
                .archived_thread()
                .is_some_and(|at| self.stops(Mark::Act(Act::Chose(Choice::Archived(at, command))))),
            Command::DismissUpdate => self.updates.unseen() > 0,
            Command::SignIn => model.reachable() && logins::agent(model).is_some(),
            Command::ProjectSettings => matches!(model.listed(), Some(Listed(Some(_)))),
            Command::AddToMachine => !model.starting() && model.project_to_add().is_some(),
            _ => !model.starting(),
        }
    }

    /// Asks for the models of what it names while it shows, as only those are named, and a provider may start its
    /// program to list them: the writer's agent on the page's machine, and each project's default agent. It draws
    /// from more than any one part, so the screen draws it again whenever anything moved.
    fn refresh(&mut self, app: &App, cx: &mut dyn Context) -> bool {
        if self.environment_lost(cx) {
            self.tell("Connection lost. Reopen this checkout after reconnecting.");
        }
        let showing_updates = cx.model().has_keys() && self.page == Some(Section::Updates);
        self.updates.follow_group(&mut Releasing(cx), showing_updates);
        if !cx.model().has_keys() {
            return false;
        }
        let on = self.target();
        let hosts = hosts(app, cx.daemons(), on);
        self.sign_ins.follow(&hosts, |machine, asked| reveal_asked(cx, machine, asked));
        if self.page.is_some_and(Section::is_accounts) {
            self.logins.follow(&hosts, &mut SigningIn(cx));
        }
        if self.page.is_some_and(Section::is_configuration) {
            self.configuration.follow_group(&mut Configuring { app, cx });
        }
        if let Some((pending, machine)) = self.pending_project.take() {
            let listed = cx.daemons().thread_list().read().listed.contains(&machine);
            if !listed && cx.model().up(machine) && cx.daemons().machines().has(machine) {
                self.pending_project = Some((pending, machine));
            } else {
                self.said = None;
                // Defaults may use another checkout's providers. A removal must stay on its owner.
                match pending {
                    PendingProject::Defaults(project) => cx.queue(Ask::ChooseDefaults(project)),
                    PendingProject::Removal(mut asking) if listed => {
                        asking.choice.reset();
                        self.asking = Some(asking);
                    }
                    PendingProject::Removal(_) => self.tell("Machine unavailable. Nothing was removed."),
                }
            }
        }
        if self.page == Some(Section::Providers) {
            if let Some(offer) = cx.model().offered(on).and_then(|offered| offered.writer)
                && let Some(agent) = offer.agent()
            {
                cx.daemons().ask_models(on, agent.to_owned());
            }
        } else if let Some(target) = self.detail
            && self.environment.is_none()
        {
            let list = cx.daemons().thread_list().read();
            for (at, project) in &list.projects {
                if *at == target
                    && list.listed.contains(&at.machine)
                    && let Some(model) = &project.defaults.model
                {
                    cx.daemons().ask_models(at.machine, model.agent.clone());
                }
            }
        }
        false
    }

    fn title(&self, _: &App, command: Command, _: &Model) -> &'static str {
        if self.in_archive() { settings::archive_title(command) } else { lithium_client::keys::entry_of(command).title }
    }

    fn run(&mut self, app: &App, command: Command, cx: &mut dyn Context) {
        let listed = cx.model().listed();
        match (command, listed) {
            (Command::Archive | Command::Delete, _) => {
                if let Some(at) = self.archived_thread() {
                    self.open = None;
                    self.said = None;
                    cx.queue(Ask::Archived(at, command));
                }
            }
            (Command::ProjectSettings, Some(Listed(Some(project)))) => {
                self.open_project(project, true);
                cx.cover(DialogKind::Settings);
            }
            (Command::AddToMachine, _) => {
                if let Some(project) = cx.model().project_to_add() {
                    cx.queue(Ask::OpenDialog(DialogOpen::AddProject(project)));
                }
            }
            (Command::SignIn, _) => {
                let on = cx.model().on();
                let Some(agent) = logins::agent(&cx.model()) else { return };
                let Some(host) = hosts(app, cx.daemons(), on).into_iter().find(|host| host.machine == on) else {
                    return;
                };
                self.open(Section::Accounts, false);
                self.select(on, &cx.model());
                self.enter(Section::Accounts);
                if let Err(reason) = self.logins.sign_in(&host, &agent, &mut SigningIn(cx)) {
                    self.tell(reason);
                }
                cx.cover(DialogKind::Settings);
            }
            (Command::Settings, _) => {
                self.open(Section::Local, listed.is_some());
                cx.cover(DialogKind::Settings);
            }
            (Command::DismissUpdate, _) => self.updates.dismiss_notice(),
            (Command::Updates, _) => {
                let reviewing = self.updates.unseen() > 0;
                self.open(Section::Updates, listed.is_some());
                self.enter(Section::Updates);
                cx.cover(DialogKind::Settings);
                if reviewing {
                    self.updates.run(Manage::Enter, &mut Releasing(cx));
                } else {
                    self.updates.look(&mut Releasing(cx));
                }
            }
            _ => {}
        }
    }

    fn heard(&mut self, app: &App, ticket: Ticket, machine: Machine, answer: Answer, cx: &mut dyn Context) {
        if self.logins.heard(ticket, updates::answered(&answer)) {
            cx.keep_hearing(ticket, machine);
            return;
        }
        self.sign_ins.heard(ticket, updates::answered(&answer), |on, asked| reveal_asked(cx, on, asked));
        if let Some(editor) = &mut self.environment
            && editor.waiting_for(ticket)
        {
            self.said = environment::heard(editor, app, answer);
            return;
        }
        if self.heard_workflows(app, ticket, &answer) {
            return;
        }
        if self.heard_adding(app, ticket, machine, &answer, cx) {
            return;
        }
        if self.preference_request == Some(ticket) {
            self.preference_request = None;
            match answer {
                Answer::Response(Response::Machines(
                    lithium_client::response::machines::MachinesResponse::Preferences(_),
                )) => {}
                Answer::Response(Response::Agent(AgentResponse::ThreadSettingChanged)) => {}
                Answer::Response(Response::Refused(why)) => self.tell(&shown_reason(app, &why)),
                _ => self.tell("Connection lost. Check the preference when the machine reconnects."),
            }
            return;
        }
        if let Some(at) = self.provider_requests.iter().position(|(asked, _)| *asked == ticket) {
            let (_, act) = self.provider_requests.remove(at);
            if let Act::Chose(Choice::RefreshProviders(_)) = act {
                let status = match answer {
                    Answer::Response(Response::Agent(AgentResponse::ProvidersRefreshed { unavailable })) => {
                        if unavailable.is_empty() {
                            Ok(())
                        } else {
                            Err(format!("Unavailable · {}", one_line(app, &unavailable.join(", "))))
                        }
                    }
                    Answer::Response(Response::Refused(reason)) => Err(shown_reason(app, &reason)),
                    Answer::Dropped => Err("Connection lost. Try again.".to_owned()),
                    _ => return,
                };
                self.refreshed.insert(machine, status);
                return;
            }
            let name = one_line(app, &cx.model().machine_name(machine));
            match answer {
                Answer::Response(Response::Refused(reason)) => {
                    self.tell(&format!("Cannot change providers on {name}. {}", shown_reason(app, &reason)));
                }
                Answer::Dropped => {
                    self.tell(&format!("Connection lost. Check the provider setting when {name} reconnects."))
                }
                _ => {}
            }
            return;
        }
        let inside = usize::from(self.room.size().0).saturating_sub(2);
        let fit = TerminalFit { app, inside };
        if self.configuration.heard(&fit, ticket, updates::answered(&answer), &mut Configuring { app, cx })
            || self.updates.heard(ticket, updates::answered(&answer), &mut Releasing(cx))
        {
            return;
        }
        let Some(at) = self.removals.iter().position(|(asked, _)| *asked == ticket) else {
            if let Some(said) = self.preferences.heard(app, ticket, answer) {
                cx.queue(Ask::Say(SaidIn::Settings, said));
            }
            return;
        };
        let (_, named) = self.removals.remove(at);
        let reason = match answer {
            Answer::Response(Response::Project(ProjectResponse::Removed)) => return cx.queue(Ask::Removed(named)),
            Answer::Response(Response::Refused(reason)) => reason,
            Answer::Dropped => return cx.queue(Ask::Say(SaidIn::List, REMOVE_DROPPED.to_owned())),
            _ => return,
        };
        let said = format!("Cannot remove it: {}", shown_reason(app, &reason));
        if cx.model().has_keys() {
            self.tell(&said);
        }
        cx.queue(Ask::Say(SaidIn::List, said));
    }
}

fn reveal_asked(cx: &mut dyn Context, machine: Machine, asked: settings::Revealed) -> Option<Ticket> {
    let ticket = match asked {
        settings::Revealed::SignIn(agent) => cx.daemons().provider_sign_in(machine, agent),
        settings::Revealed::Pooled(connection) => cx.daemons().pooled_accounts(machine, connection),
    };
    let ticket = ticket.ok()?;
    cx.hear(ticket);
    Some(ticket)
}

#[cfg(test)]
mod tests {
    use crate::testing::*;
    use lithium_client::machine::{Linked, Machine};
    use lithium_protocol::request::{self, ProjectChange};
    use lithium_protocol::{
        ClientMessage, Defaults, Project, ProjectAction, ProjectRepository, RuntimeMode, ThreadState, WorkspaceUpdate,
    };

    #[test]
    fn switching_machine_in_thread_defaults_sends_only_to_the_selected_machine() {
        let (app, machines, sent) =
            among(120, 30, thread_page(earlier()), &["Laptop", "Studio"], |machines| machines.named("Laptop").unwrap());
        let studio = machines.named("Studio").unwrap();
        app.proxy().send(FromMachine { machine: studio, said: WholeList::default() }).unwrap();
        settled(&app);
        in_settings(&app, &["Remote machines", "Laptop", "Thread defaults"]);
        app.press("m");
        mark(&app, "Studio");
        app.press("enter");
        choose_value(&app, "Permissions", "Supervised");

        let modes: Vec<_> = sent
            .borrow()
            .iter()
            .filter_map(|(machine, message)| match message {
                ClientMessage::SetDefaultMode(request::SetDefaultMode { mode }) => Some((*machine, *mode)),
                _ => None,
            })
            .collect();
        assert_eq!(modes, [(studio, RuntimeMode::ApprovalRequired)]);
    }

    /// Opened at another setting's values, the keys would change that one instead.
    #[test]
    fn a_setting_found_by_search_opens_at_its_own_values() {
        let (app, sent) = listing(100, 30, threads());
        crate::testing::shortcut(&app, "s s");
        app.type_text("fast mode");
        settled(&app);
        app.press("enter");
        settled(&app);
        app.press("enter");
        settled(&app);

        assert_eq!(*sent.borrow(), [ClientMessage::LetAgentsStartFast(request::LetAgentsStartFast { allowed: true })]);
    }

    #[test]
    fn project_removal_in_settings_defaults_to_cancel() {
        let (app, sent) = listing(100, 40, threads());
        let empty = project("/srv/empty");
        app.proxy().send(WorkspaceUpdate::ProjectListed { project: empty.clone() }).unwrap();
        settled(&app);
        in_settings(&app, &["Projects", "empty", "Remove project"]);
        let asked = settled(&app);
        app.press("enter");
        let sent_early = sent.borrow().clone();
        app.press("enter");
        app.press("right");
        app.press("enter");

        assert!(asked.contains("Remove project “empty”?"), "{asked}");
        assert!(sent_early.is_empty());
        assert_eq!(*sent.borrow(), [ClientMessage::RemoveProject(request::RemoveProject { project: empty.id })]);
    }

    /// Confirming a cached checkout could delete threads its owner created since the catalogue update.
    #[test]
    fn removing_a_cached_checkout_needs_confirmation_against_the_owners_current_threads() {
        use lithium_protocol::{CachedListing, GroupUpdate};

        let (app, machines, sent) = among(100, 34, thread_page(earlier()), &["mini"], |_| Machine::HERE);
        let machine = machines.named("mini").unwrap();
        let remote = project("/work/atlas");
        let listing = CachedListing {
            machine: "mini".into(),
            confirmed: 1,
            current: false,
            projects: vec![remote.clone()],
            repositories: Vec::new(),
            scratch: None,
            threads: Vec::new(),
        };
        app.proxy().send(GroupUpdate::Catalogue { listings: vec![listing] }).unwrap();
        settled(&app);
        let removals = || {
            sent.borrow()
                .iter()
                .filter_map(|(on, message)| match message {
                    ClientMessage::RemoveProject(asked) => Some((*on, asked.project)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };

        in_settings(&app, &["Projects", "atlas", "Remove project on mini"]);
        app.press("right");
        app.press("enter");
        assert!(removals().is_empty());

        let latest = WholeList {
            projects: vec![remote.clone()],
            threads: vec![summary(2, &remote.folder, "New work", ThreadState::Idle)],
            ..Default::default()
        };
        app.proxy().send(FromMachine { machine, said: latest }).unwrap();
        settled(&app);
        app.press("right");
        app.press("enter");
        assert_eq!(removals(), [(machine, remote.id)]);
    }

    /// A stale client must never replace new project settings while it changes a preference.
    #[test]
    fn choosing_a_preferred_checkout_sends_only_the_target_to_the_local_daemon() {
        let (app, machines, sent) =
            among_linked(100, 34, thread_page(earlier()), vec![Linked::both("mini")], |_| Machine::HERE);
        let mini = machines.named("mini").unwrap();
        let (here, there) = ("/home/someone/atlas", "/Users/someone/atlas");
        let setup = ProjectAction {
            id: "setup".to_owned(),
            name: "Setup".to_owned(),
            command: "make deps".to_owned(),
            run_on_worktree_create: true,
            agent_waits: false,
        };
        let defaults = Defaults { model: None, mode: Some(RuntimeMode::ApprovalRequired) };
        let kept = Project {
            title: "Atlas".to_owned(),
            defaults: defaults.clone(),
            actions: vec![setup.clone()],
            ..project(here)
        };
        let list = |project: Project, folder: &str| WholeList {
            agents: vec!["test".to_owned()],
            choosing: Vec::new(),
            accounts: Vec::new(),
            remembered: Default::default(),
            projects: vec![project],
            threads: vec![summary(1, folder, "Fix the list", ThreadState::Idle)],
        };
        app.proxy().send(list(kept, here)).unwrap();
        let own = Project { title: "atlas of its own".to_owned(), ..project(there) };
        app.proxy().send(FromMachine { machine: mini, said: list(own, there) }).unwrap();
        settled(&app);
        for (machine, request) in repositories_asked() {
            let folder = if machine == mini { there } else { here };
            let repository = Some("github.com/someone/atlas".to_owned());
            let projects = vec![ProjectRepository { project: project_of(folder), repository }];
            app.proxy().send(FromMachine { machine, said: lithium_testing::reply(request, Ok(projects)) }).unwrap();
        }
        in_settings(&app, &["Projects", "Atlas", "Preferred machine", "mini"]);
        app.press("right");
        app.press("enter");
        settled(&app);

        let expected = request::EditProject {
            machine: Some("mini".to_owned()),
            project: project_of(there),
            change: ProjectChange::Prefer,
        };
        let edits: Vec<_> = sent
            .borrow()
            .iter()
            .filter_map(|(machine, message)| match message {
                ClientMessage::EditProject(edit) => Some((*machine, edit.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(edits, [(Machine::HERE, expected)]);
    }
}
