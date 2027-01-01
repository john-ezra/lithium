//! Settings keeps the machine being configured independent of the open conversation. The sidebar and search lead to the same pages, which use the client library's settings and choices.

mod accounts;
mod adding;
mod asked;
mod configuration;
mod controls;
mod environment;
mod layout;
mod logins;
mod machine_page;
mod navigation;
mod projects;
mod proxies;
mod setup;
mod updates;
mod workflows;

use crate::daemons::Daemons;
use crate::feature::{Ask, Feature, Heard, KeyState, Opening, Place, SaidIn, View, Word};
use crate::keys::{Command, DialogKind, Hint, Owner, entry_of};
use crate::listing::Listed;
use crate::look::{self, Look};
use crate::notify;
use crate::parts;
use crate::preferences;
use crate::shown::Showing;
use asked::Asked;
pub(super) use controls::{Menu, Menus, select};
use gpui::{
    App, AppContext, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, Keystroke, ParentElement,
    ScrollHandle, Styled, Subscription, Window, div,
};
use gpui_component::input::{InputEvent, InputState};
use lithium_client::client::{Notice, Part, Ticket};
use lithium_client::data::MachineKind;
use lithium_client::machine::{Machine, ThreadAt};
use lithium_client::settings::adding::Add;
use lithium_client::settings::configuration::Action as ConfigAction;
use lithium_client::settings::environment::Edit;
use lithium_client::settings::projects::ProjectRow;
use lithium_client::settings::workflows::WorkflowRow;
use lithium_client::settings::{
    self, Choice, Fit, General, Host, Manage, Providers, SEARCH_ASKS, STARTUP_CHECK_AFTER, Section,
};
use logins::SigningIn;
use machine_page::MachinePage;
use std::collections::HashMap;

/// What choosing a row does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Chose(Choice),
    /// A row of the launch options.
    Account(accounts::Row),
    /// A row of the proxy connections.
    Proxy(proxies::Row),
    Updates(updates::Act),
    /// How a thread that wants attention is told of.
    Notify(lithium_client::notify::Mode),
    Configure(ConfigAction),
    Project(ProjectRow),
    /// A row of a checkout's environment.
    Environment(Edit),
    /// A row of a project's workflows.
    Workflow(WorkflowRow),
    /// A row of the page that adds a project to another machine.
    Adding(Add),
}

impl From<ConfigAction> for Act {
    fn from(action: ConfigAction) -> Self {
        Act::Configure(action)
    }
}

impl From<ProjectRow> for Act {
    fn from(row: ProjectRow) -> Self {
        Act::Project(row)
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

impl From<Choice> for Act {
    fn from(choice: Choice) -> Self {
        Act::Chose(choice)
    }
}

impl Act {
    fn does(self) -> &'static str {
        match self {
            Act::Chose(choice) => choice.does(),
            Act::Account(_) | Act::Proxy(_) => "",
            Act::Updates(act) => act.does(),
            Act::Notify(_) | Act::Configure(_) => "choose",
            Act::Project(row) => row.does(),
            Act::Workflow(row) => row.does(),
            Act::Environment(_) | Act::Adding(_) => "open",
        }
    }
}

type Line = settings::Line<Act>;
type Mark = settings::Mark<Act>;

pub struct Settings {
    focus: FocusHandle,
    /// What is typed while the sections show, which lists what it finds in their place.
    search: Entity<InputState>,
    page: Option<Section>,
    visible: bool,
    /// The row marked while no page shows: none for the first.
    at: Option<Mark>,
    /// The row marked on a page: none for the first, or the one a search found.
    cursor: Option<Act>,
    /// The previous order lets the cursor stay near a thread that has left the archive.
    archive_stops: Vec<settings::Stop<Act>>,
    /// Only remote pages have a target here. Switching chats never changes it.
    remote: Option<Machine>,
    menu: Option<Menu>,
    from_accounts: bool,
    /// What the dialog says under its rows until the next key.
    said: Option<String>,
    asked: Asked,
    logins: settings::logins::Logins<Ticket>,
    /// What came of the last refresh of each machine's providers.
    refreshed: HashMap<Machine, Result<(), String>>,
    /// The selected machine's launch options or proxy connections.
    within: Option<Box<dyn MachinePage>>,
    updates: updates::Updates,
    configuration: configuration::Configuration,
    projects: projects::Projects,
    scroll: ScrollHandle,
    sidebar: ScrollHandle,
    _typed: Subscription,
}

impl EventEmitter<Ask> for Settings {}

/// How the app sets a name or a reason in a row: on one line where it is a name, and as it is where it is a reason,
/// which the row wraps.
struct DesktopFit;

impl Fit for DesktopFit {
    fn one_line(&self, text: &str) -> String {
        crate::look::one_line(text)
    }

    fn wrapped(&self, text: &str) -> Vec<String> {
        vec![self.one_line(text)]
    }
}

impl Settings {
    fn machine(&self) -> Machine {
        self.remote.unwrap_or(Machine::HERE)
    }

    fn lines(&self, cx: &App) -> Vec<Line> {
        match self.page {
            None => {
                settings::search_on(&self.search.read(cx).value(), &hosts(cx), |section| self.page_lines(section, cx))
            }
            Some(Section::Projects) => self.projects.lines(cx),
            Some(page) => self.page_lines(page, cx),
        }
    }

    fn page_lines(&self, page: Section, cx: &App) -> Vec<Line> {
        let snapshot = Daemons::global(cx).snapshot();
        let on = self.machine();
        if self.remote.is_some() && !snapshot.roster().has(on) && !self.logins.showing() {
            return vec![Line::Said("This machine was switched off or removed from the group.".into())];
        }
        if (self.within.is_some() || matches!(page, Section::Threads | Section::Accounts))
            && !self.logins.showing()
            && let Some(unavailable) = settings::unavailable(on, &hosts(cx))
        {
            return unavailable;
        }
        if let Some(within) = &self.within {
            return within.lines(cx);
        }
        match page {
            Section::Local | Section::Remote | Section::Group => {
                let mut lines = settings::overview(page, self.remote, &hosts(cx), &DesktopFit);
                // The machine switcher stays in the desktop header, even as the list scrolls.
                if let Some(remote) = self.remote {
                    lines.retain(|line| !line.holds(Mark::Act(Choice::Remote(remote).into())));
                }
                lines
            }
            Section::General | Section::Defaults => {
                let (theme, themes) = Look::global(cx).theme();
                let listed = snapshot.machines_listed();
                let profile = listed.as_ref().and_then(|group| group.preferences.as_deref());
                let presets = listed.as_ref().map(|group| group.presets.clone()).unwrap_or_default();
                let notify = notify::mode(cx);
                let modes = lithium_client::notify::Mode::ALL;
                let notifications = vec![Line::values(
                    "Thread notifications",
                    modes.map(|mode| (Mark::Act(Act::Notify(mode)), mode.label().to_owned())).into(),
                    modes.iter().position(|mode| *mode == notify),
                )];
                let page = General {
                    theme,
                    themes: &themes,
                    notifications,
                    threads_by: preferences::threads_by(cx),
                    profile,
                    presets: &presets,
                    group_defaults: page == Section::Defaults,
                    in_force: preferences::in_force(cx),
                };
                settings::general(page, &DesktopFit)
            }
            Section::Threads => match snapshot.offer(on) {
                Some(offer) => settings::threads(
                    offer.default_mode,
                    offer.agents_start_fast,
                    offer.keep_awake,
                    offer.remove_worktrees_on_archive,
                    &DesktopFit,
                ),
                None => vec![Line::Said("Asking the daemon…".to_owned())],
            },
            Section::AllAccounts => self.logins.overview(&hosts(cx), &DesktopFit),
            Section::Accounts => self.logins.lines(&hosts(cx), &self.asked.sign_ins, &DesktopFit),
            Section::Providers => {
                let hosts = hosts(cx);
                let offer = snapshot.offer(on);
                let writer = offer.as_ref().and_then(|offer| offer.writer.as_ref());
                let pending = |choice| self.asked.waits_on(Act::Chose(choice));
                let model_name = |agent: &str, model: &str| snapshot.model_name(on, agent.to_owned(), model.to_owned());
                let page = Providers {
                    hosts: &hosts,
                    sign_ins: &self.asked.sign_ins,
                    on,
                    writer,
                    refreshed: &self.refreshed,
                    pending: &pending,
                    model_name: &model_name,
                };
                settings::providers(&page, &DesktopFit)
            }
            Section::Updates => self.updates.lines(cx),
            Section::Configuration | Section::Library => self.configuration.lines(&hosts(cx)),
            Section::Projects => projects::page(cx),
            Section::Archive => {
                let read = Listed::of(cx);
                settings::archive(read.list(), read.family(), read.groups(), &read.snapshot().roster(), &DesktopFit)
            }
            // Put up in Settings' place as the page opens.
            Section::Keybindings
            | Section::Environments
            | Section::Connection
            | Section::ScheduledTasks
            | Section::SourceControl => Vec::new(),
        }
    }

    fn act(&mut self, act: Act, window: &mut Window, cx: &mut Context<Self>) {
        self.forget_asked();
        match act {
            Act::Chose(Choice::Open(section)) => self.enter(section, window, cx),
            Act::Chose(Choice::Archived(at, command)) => {
                self.menu = None;
                self.said = None;
                cx.emit(Ask::Say(Word::Archived(at, command)));
            }
            Act::Chose(Choice::Remote(machine)) => self.switch_to(machine, window, cx),
            Act::Chose(Choice::On(machine, section)) => {
                self.from_accounts = self.page == Some(Section::AllAccounts);
                self.remote = (machine != Machine::HERE).then_some(machine);
                self.enter(section, window, cx);
            }
            Act::Chose(Choice::Theme(choice)) => look::choose(choice, cx),
            Act::Chose(Choice::ThreadsBy(by)) => {
                preferences::list_threads_by(by, cx);
                cx.emit(Ask::Say(Word::Preferences));
            }
            Act::Chose(Choice::Login(action)) => {
                self.asked.sign_ins.hide();
                self.logins.act(action, &hosts(cx), &mut SigningIn::new(cx));
                if self.logins.showing() {
                    self.scroll.scroll_to_item(0);
                }
            }
            Act::Chose(Choice::Accounts(machine)) => {
                self.open_within(Box::new(accounts::Accounts::new(machine, window, cx)));
            }
            Act::Chose(Choice::Proxies(machine)) => {
                load_agent_settings(machine, cx);
                self.open_within(Box::new(proxies::Proxies::new(machine, window, cx)));
            }
            Act::Chose(Choice::Writer) => {
                cx.emit(Ask::PutUp(Opening::Writer(self.machine())));
            }
            Act::Chose(Choice::Connect(machine)) => {
                if let Some(client) = Daemons::global(cx).client() {
                    client.connect(machine);
                }
            }
            Act::Chose(choice) => {
                if let Some(said) = self.asked.ask(choice, self.machine(), self.page == Some(Section::Defaults), cx) {
                    self.said = Some(said);
                }
                if let Choice::RefreshProviders(machine) = choice {
                    self.refreshed.remove(&machine);
                }
            }
            Act::Account(_) | Act::Proxy(_) => {
                if let Some(page) = &mut self.within {
                    page.chose(act, window, cx);
                    self.said = page.take_said();
                    // The field it is typed in has the keys, and Settings those of a secret.
                    let to = page.field_focus(cx).unwrap_or_else(|| self.focus.clone());
                    window.focus(&to, cx);
                }
            }
            Act::Updates(updates::Act::Manage(Manage::Install(only))) => {
                if let Some(confirmation) = self.updates.confirm_install(only) {
                    cx.emit(Ask::Confirm(confirmation));
                }
            }
            Act::Updates(act) => {
                if let Some(said) = self.updates.act(act, cx) {
                    self.said = Some(said);
                }
                self.reopen_if_asked(cx);
            }
            Act::Notify(mode) => self.said = notify::choose(mode, cx).map(str::to_owned),
            Act::Configure(action) => {
                for ask in self.configuration.chose(action, window, cx) {
                    cx.emit(ask);
                }
                if action.turns_page() {
                    self.scroll.scroll_to_item(0);
                }
            }
            Act::Project(row) => {
                let focus = self.focus.clone();
                self.said = self.projects.chose(row, &mut self.cursor, &focus, window, cx);
                self.scroll.scroll_to_item(0);
            }
            Act::Environment(edit) => {
                let focus = self.focus.clone();
                self.said = self.projects.edit(edit, &mut self.cursor, &focus, window, cx);
            }
            Act::Workflow(row) => {
                let focus = self.focus.clone();
                self.said = self.projects.workflow(row, &mut self.cursor, &focus, window, cx);
                self.show_from_top(cx);
            }
            Act::Adding(add) => {
                let focus = self.focus.clone();
                self.said = self.projects.add(add, &mut self.cursor, &focus, window, cx);
            }
        }
        cx.notify();
    }

    /// A confirmation takes the keys while it is up, so a choice or a key here means none is: what a part asked and the
    /// user backed out of is forgotten, so that going on with a later question runs only what that one asked.
    fn forget_asked(&mut self) {
        self.updates.forget_asked();
        self.configuration.forget_asked();
        self.projects.forget_asked();
        if let Some(page) = &mut self.within {
            page.forget_asked();
        }
    }

    fn open_within(&mut self, page: Box<dyn MachinePage>) {
        self.asked.sign_ins.hide();
        (self.within, self.cursor) = (Some(page), None);
        self.scroll.scroll_to_item(0);
    }

    fn archived(&self) -> Option<ThreadAt> {
        let Act::Chose(Choice::Archived(at, _)) = self.cursor? else { return None };
        (self.visible && self.page == Some(Section::Archive)).then_some(at)
    }

    /// What the row marked now does, where it is a page's.
    fn marked_act(&self, cx: &App) -> Option<Act> {
        match self.marked(&self.lines(cx)) {
            Some(Mark::Act(act)) => Some(act),
            _ => None,
        }
    }

    /// Where the updates page asked for the app to be replaced with the one installed here, the shell is asked to.
    fn reopen_if_asked(&mut self, cx: &mut Context<Self>) {
        if self.updates.reopen_asked() {
            cx.emit(Ask::Reopen);
        }
    }
}

/// A row's `name` with a switch at the row's right, `on` or off: a setting that the row itself turns.
fn switched(name: Div, on: bool, cx: &App) -> Div {
    div().flex().items_center().gap(look::UNIT * 4.).child(name.flex_1().min_w_0()).child(parts::switch(on, cx))
}

/// Only opening a page which needs agent data starts a dormant work connection. Search and machine lists read the snapshot.
pub(super) fn load_agent_settings(on: Machine, cx: &App) {
    let daemons = Daemons::global(cx);
    if let Some(client) = daemons.client()
        && daemons
            .snapshot()
            .machines()
            .iter()
            .any(|host| host.machine == on && host.dormant && host.kind != MachineKind::Controller)
    {
        client.connect(on);
    }
}

/// Each machine of the group, this one first, with the providers its daemon offers once it is up and its list is held.
pub(super) fn hosts(cx: &App) -> Vec<Host> {
    let snapshot = Daemons::global(cx).snapshot();
    let list = snapshot.list();
    snapshot
        .machines()
        .into_iter()
        .map(|state| {
            let up = state.down.is_none();
            let held = state.machine == Machine::HERE || list.listed.contains(&state.machine);
            let offer = snapshot.offer(state.machine).filter(|_| up && held);
            Host {
                machine: state.machine,
                name: if state.machine == Machine::HERE { "This machine".to_owned() } else { state.name.clone() },
                controller: state.kind == MachineKind::Controller,
                dormant: state.dormant,
                up,
                accounts: offer.as_ref().map(|offer| offer.accounts.clone()),
                proxies: offer.map(|offer| offer.proxies).unwrap_or_default(),
            }
        })
        .collect()
}

impl View for Settings {
    const OWNERS: &[Owner] = &[Owner::Dialog(DialogKind::Settings)];

    fn available(&self, command: Command, cx: &App) -> bool {
        match command {
            Command::Settings | Command::Updates => true,
            Command::Archive | Command::Delete => self
                .archived()
                .is_some_and(|at| settings::archive_allows(&Daemons::global(cx).snapshot().list(), at, command)),
            Command::DismissUpdate => self.updates.has_notice(),
            Command::SignIn => logins::agent(cx).is_some(),
            _ => false,
        }
    }

    fn title(&self, command: Command, _cx: &App) -> &'static str {
        if self.page == Some(Section::Archive) { settings::archive_title(command) } else { entry_of(command).title }
    }

    fn acts_on(&self, _command: Command, cx: &App) -> Option<String> {
        Some(Daemons::global(cx).snapshot().list().threads.get(&self.archived()?)?.title.clone())
    }

    fn run(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        match command {
            Command::Archive | Command::Delete => {
                if let Some(at) = self.archived() {
                    self.act(Choice::Archived(at, command).into(), window, cx);
                }
            }
            Command::SignIn => {
                if let Some((machine, agent)) = logins::agent(cx) {
                    cx.emit(Ask::PutUp(Opening::SignIn(machine, agent)));
                }
            }
            Command::Settings => cx.emit(Ask::PutUp(Opening::Settings(Section::Local))),
            Command::Updates => cx.emit(Ask::PutUp(Opening::CheckUpdates)),
            Command::DismissUpdate => self.updates.dismiss_notice(cx),
            _ => {}
        }
    }

    fn opened(&mut self, opening: &Opening, window: &mut Window, cx: &mut Context<Self>) {
        self.visible = true;
        if let Opening::SettingsBack(on) = *opening {
            self.remote = (on != Machine::HERE).then_some(on);
        }
        if matches!(opening, Opening::Plain(DialogKind::Settings) | Opening::SettingsBack(_)) {
            // A separate dialog either covered the overview, or was opened on a row of the active page.
            if self.page.is_some_and(|page| page.apart().is_some()) {
                self.back(window, cx);
            }
            cx.notify();
            return;
        }
        let before = preferences::threads_by(cx);
        preferences::read_again(cx);
        if before != preferences::threads_by(cx) {
            cx.emit(Ask::Say(Word::Preferences));
        }
        notify::read_again(cx);
        self.leave_page(cx);
        self.remote = None;
        self.from_accounts = false;
        self.refreshed.clear();
        self.search.update(cx, |search, cx| search.set_value("", window, cx));
        self.at = None;
        self.sidebar.scroll_to_item(0);
        if *opening == Opening::CheckUpdates {
            self.page = Some(Section::Updates);
            self.cursor = self.updates.open(true, cx).map(Act::from);
        }
        if let Opening::Settings(section) = opening
            && *section != Section::Local
        {
            self.enter(*section, window, cx);
        }
        if let Opening::SignIn(machine, agent) = opening {
            self.remote = (*machine != Machine::HERE).then_some(*machine);
            self.page = Some(Section::Accounts);
            self.logins.set_machine(Some(*machine));
            let host = hosts(cx).into_iter().find(|host| host.machine == *machine);
            let result = host
                .as_ref()
                .ok_or("Could not reach this machine.")
                .and_then(|host| self.logins.sign_in(host, agent, &mut SigningIn::new(cx)));
            self.follow_logins(cx);
            self.said = result.err().map(str::to_owned);
        }
        if let Opening::Project(project) = opening {
            self.enter(Section::Projects, window, cx);
            self.cursor = Some(Act::Project(ProjectRow::Defaults(*project)));
        }
        if let Opening::AddProject(project) = opening {
            self.enter(Section::Projects, window, cx);
            let focus = self.focus.clone();
            self.said = self.projects.chose(ProjectRow::Add(*project), &mut self.cursor, &focus, window, cx);
        }
        self.scroll.scroll_to_item(0);
        cx.notify();
    }

    fn key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.forget_asked();
        if !self.editing(cx) && self.menu_key(keystroke, window, cx) {
            return true;
        }
        if self.logins.showing() {
            self.login_key(keystroke, cx);
            cx.notify();
            return true;
        }
        if self.page == Some(Section::Projects) {
            if self.projects.reading() && self.scrolled(keystroke) {
                cx.notify();
                return true;
            }
            if let Some((taken, row)) = self.projects.workflow_key(keystroke, cx) {
                self.said = None;
                if let Some(row) = row {
                    self.act(Act::Workflow(row), window, cx);
                }
                cx.notify();
                return taken;
            }
            let focus = self.focus.clone();
            if let Some((taken, said)) = self.projects.key(keystroke, &mut self.cursor, &focus, window, cx) {
                self.said = said;
                cx.notify();
                return taken;
            }
        }
        let marked = self.within.as_ref().and_then(|_| self.marked_act(cx));
        if let Some(page) = &mut self.within {
            let field = page.field_focus(cx).is_some();
            self.said = None;
            let (taken, confirm) = page.key(keystroke, marked, window, cx);
            if let Some(said) = page.take_said() {
                self.said = Some(said);
            }
            if let Some(confirmation) = confirm {
                cx.emit(Ask::Confirm(confirmation));
            }
            // The field has the keys while something is typed in it, and Settings otherwise.
            let to = page.field_focus(cx);
            if field != to.is_some() {
                window.focus(&to.unwrap_or_else(|| self.focus.clone()), cx);
            }
            if taken {
                cx.notify();
                return true;
            }
            // What is asked is typed in its field, which the key goes on to.
            if field {
                return false;
            }
        }
        if self.page.is_some_and(Section::is_configuration)
            && let Some(taken) = self.configuration_key(keystroke, window, cx)
        {
            cx.notify();
            return taken;
        }
        if keystroke.modifiers.modified() && !keystroke.modifiers.shift {
            return false;
        }
        let taken = match keystroke.key.as_str() {
            "left" if self.step_across(-1, cx) => true,
            "right" if self.step_across(1, cx) => true,
            "up" | "down" => {
                self.step(&self.lines(cx), if keystroke.key == "up" { -1 } else { 1 }, cx);
                true
            }
            "pageup" | "pagedown" if self.page == Some(Section::Archive) => {
                let lines = self.lines(cx);
                let visible = self.scroll.top_item()..self.scroll.bottom_item();
                let count = Line::stops(lines.get(visible).unwrap_or_default()).len().max(1) as isize;
                self.step(&lines, if keystroke.key == "pageup" { -count } else { count }, cx);
                true
            }
            "tab" if self.page.is_some() && !self.editing(cx) => {
                self.sidebar(window, cx);
                true
            }
            "enter" | "tab" | "right"
                if keystroke.key == "enter"
                    || self.page.is_none() && (keystroke.key == "tab" || !self.searching(cx)) =>
            {
                self.said = None;
                let lines = self.lines(cx);
                if let Some(mark) = self.marked(&lines) {
                    self.choose(mark, window, cx);
                }
                true
            }
            "escape" | "left" if keystroke.key == "escape" || self.page.is_some() && !self.editing(cx) => {
                self.said = None;
                if self.page.is_some() {
                    self.back(window, cx);
                } else if !self.search.read(cx).value().is_empty() {
                    // Escape first clears what is typed.
                    self.search.update(cx, |search, cx| search.set_value("", window, cx));
                    self.at = None;
                } else {
                    cx.emit(Ask::Close);
                }
                true
            }
            _ => false,
        };
        cx.notify();
        taken
    }

    fn key_state(&self, _cx: &App) -> KeyState {
        KeyState { opened_by: Some(Command::Settings), ..KeyState::default() }
    }

    /// The machine page and the checkout's environment can both hold unsaved secrets.
    fn put_away(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.visible = false;
        self.archive_stops.clear();
        self.forget_asked();
        self.configuration.put_away();
        self.asked.sign_ins.hide();
        self.logins.close(&mut SigningIn::new(cx));
        self.within = None;
        self.menu = None;
        self.projects.put_away(cx);
    }

    fn hints(&self, cx: &App) -> Vec<Hint> {
        if self.menu.is_some() {
            return self.menu_hints(Vec::new());
        }
        if let Some(hints) = self.logins.hints() {
            return hints;
        }
        if self.page.is_some_and(Section::is_configuration)
            && let Some(hints) = self.configuration.hints()
        {
            return if self.editing(cx) { hints } else { self.menu_hints(hints) };
        }
        let lines = self.lines(cx);
        let marked = self.marked(&lines);
        let act = match marked {
            Some(Mark::Act(act)) => Some(act),
            _ => None,
        };
        if let Some(page) = &self.within
            && page.asks()
        {
            return page.hints(act, cx);
        }
        if self.page == Some(Section::Projects)
            && let Some(hints) = self.projects.hints(act)
        {
            return hints;
        }
        let enter = match marked {
            Some(mark) if settings::dropdown(&Line::stops(&lines), mark).is_some() => Some(Hint::own("enter", "open")),
            Some(mark) if lines.iter().any(|line| matches!(line, Line::Switch { .. }) && line.holds(mark)) => {
                Some(Hint::own("enter", "toggle"))
            }
            Some(Mark::Act(act)) if act.does().is_empty() => None,
            Some(Mark::Act(act)) => Some(Hint::own("enter", act.does())),
            Some(Mark::Section(_) | Mark::Setting(..)) => Some(Hint::own("enter", "open")),
            None => None,
        };
        let escape = match self.page {
            Some(_) => Hint::own("esc", "back"),
            None if !self.search.read(cx).value().is_empty() => Hint::own("esc", "clear"),
            None => Hint::own("esc", "close"),
        };
        let mut own = self.within.as_ref().map(|page| page.hints(act, cx)).unwrap_or_default();
        if self.page == Some(Section::Archive) {
            own.push(Hint::own("pgup pgdn", "scroll"));
        }
        if layout::button_row(&lines, marked).is_some() {
            own.push(Hint::own("←→", "move between buttons"));
        }
        let sidebar = self.page.map(|_| Hint::own("tab", "sections"));
        self.menu_hints(enter.into_iter().chain(own).chain([escape, Hint::own("↑↓", "move")]).chain(sidebar).collect())
    }

    fn focus(&self, cx: &App) -> Option<FocusHandle> {
        if let Some(field) = self.within.as_ref().and_then(|page| page.field_focus(cx)) {
            return Some(field);
        }
        if let Some(field) =
            self.configuration.field_focus(cx).filter(|_| self.page.is_some_and(Section::is_configuration))
        {
            return Some(field);
        }
        if let Some(field) = self.projects.field_focus(cx) {
            return Some(field);
        }
        match self.page {
            None => Some(self.search.focus_handle(cx)),
            Some(_) => Some(self.focus.clone()),
        }
    }

    /// What is typed in answer to a machine's page, or a project's setup or environment not yet saved, as the
    /// terminal's Settings counts it.
    fn has_input(&self, cx: &App) -> bool {
        self.logins.showing()
            || self.within.as_ref().is_some_and(|page| page.has_input(cx))
            || self.configuration.typing()
            || self.projects.has_input(cx)
    }

    fn lets_reopen(&self, _cx: &App) -> bool {
        self.page == Some(Section::Updates)
    }

    fn left_notes(&self, _cx: &App) -> Vec<String> {
        self.updates.not_updated()
    }

    fn heard(&mut self, heard: Heard, window: &mut Window, cx: &mut Context<Self>) {
        match heard {
            Heard::Notice(Notice::Answered { ticket, outcome, .. }) => {
                self.login_answer(*ticket, outcome, cx);
                let focus = self.focus.clone();
                if let Some(said) =
                    self.projects.heard_workflows(*ticket, outcome, &mut self.cursor, &focus, window, cx)
                {
                    self.said = said;
                    self.show_from_top(cx);
                } else if self.projects.heard_adding(*ticket, outcome, &mut self.cursor, cx) {
                } else if let Some(said) = self.projects.answered(*ticket, outcome, cx) {
                    self.said = Some(said);
                } else if let Some(said) = self.asked.answered(*ticket, outcome, &mut self.refreshed, cx) {
                    self.said = Some(said);
                } else if let Some(page) = &mut self.within
                    && let Some(said) = page.answered(*ticket, outcome)
                {
                    self.said = Some(said);
                } else {
                    self.updates.answered(*ticket, outcome, cx);
                    self.reopen_if_asked(cx);
                    self.configuration.answered(*ticket, outcome, cx);
                }
                cx.notify();
            }
            Heard::Notice(Notice::Went(machine)) if self.remote == Some(*machine) => {
                self.leave_page(cx);
                self.page = Some(Section::Remote);
                cx.notify();
            }
            Heard::Notice(Notice::Dropped { machine, .. }) => {
                if self.machine() == *machine && (self.within.is_some() || self.page == Some(Section::Threads)) {
                    self.menu = None;
                }
                self.asked.sign_ins.disconnected(*machine);
                self.follow_logins(cx);
                cx.notify();
            }
            Heard::Notice(Notice::Changed(Part::Group | Part::Offers | Part::Machines | Part::Models | Part::List))
            | Heard::Link
            | Heard::Word(Word::Preferences) => {
                self.updates.followed(self.visible && self.page == Some(Section::Updates), cx);
                self.follow_logins(cx);
                if self.visible
                    && matches!(self.page, Some(Section::Providers | Section::Accounts | Section::AllAccounts))
                {
                    self.asked.follow(&hosts(cx), cx);
                }
                if self.visible && self.page.is_some_and(Section::is_configuration) {
                    self.configuration.followed(cx);
                }
                if let Some(said) = self.projects.moved(cx) {
                    self.said = Some(said);
                }
                cx.notify();
            }
            Heard::Word(Word::Say(SaidIn::Settings, said)) => {
                self.said = Some(said.clone());
                cx.notify();
            }
            Heard::Confirmed(_) => {
                self.updates.confirmed(cx);
                self.reopen_if_asked(cx);
                for ask in self.configuration.confirmed(cx) {
                    cx.emit(ask);
                }
                if let Some(said) = self.projects.confirmed(&mut self.cursor, cx) {
                    self.said = Some(said);
                }
                if let Some(page) = &mut self.within {
                    page.confirmed(cx);
                    if let Some(said) = page.take_said() {
                        self.said = Some(said);
                    }
                }
                cx.notify();
            }
            _ => {}
        }
        self.updates.tell_page(cx);
    }
}

impl Feature for Settings {
    const PLACE: Place = Place::Dialog;

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(SEARCH_ASKS));
        let typed = cx.subscribe(&search, |settings: &mut Self, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) && settings.page.is_none() {
                // What the search lists has changed, so its first row is marked.
                settings.at = None;
                settings.sidebar.scroll_to_item(0);
                settings.scroll.scroll_to_item(0);
                cx.notify();
            }
        });
        // An app that takes the place of one an update replaced has just been updated, as the terminal interface's has.
        if !crate::reopen::resumes(cx) {
            cx.spawn(async move |settings, cx| {
                cx.background_executor().timer(STARTUP_CHECK_AFTER).await;
                _ = settings.update(cx, |settings, cx| settings.updates.check_on_startup(cx));
            })
            .detach();
        }
        Self {
            focus: cx.focus_handle(),
            search,
            page: None,
            visible: false,
            at: None,
            cursor: None,
            archive_stops: Vec::new(),
            remote: None,
            menu: None,
            from_accounts: false,
            said: None,
            asked: Asked::default(),
            logins: Default::default(),
            refreshed: HashMap::new(),
            within: None,
            updates: updates::Updates::default(),
            configuration: configuration::Configuration::new(window, cx),
            projects: projects::Projects::default(),
            scroll: ScrollHandle::new(),
            sidebar: ScrollHandle::new(),
            _typed: typed,
        }
    }
}
