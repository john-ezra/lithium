//! Settings, a dialog as the terminal interface's: its first page lists the sections, and is searched by typing, and
//! each section opens a page of settings. Which sections and settings there are, their words and choices, what a
//! search finds and which value is in force are the client library's ([`lithium_client::settings`]); this draws them,
//! takes the keys, and asks for each change, showing a value as the daemon or this machine holds it once the change is
//! made, and saying why where it is not.

mod accounts;
mod adding;
mod asked;
mod configuration;
mod environment;
mod logins;
mod machine_page;
mod projects;
mod proxies;
mod setup;
mod updates;

use crate::daemons::Daemons;
use crate::dialog;
use crate::feature::{Ask, Feature, Heard, KeyState, Opening, Place, SaidIn, View, Word};
use crate::keys::{Command, DialogKind, Hint, Owner};
use crate::look::{self, LINE, Look, MARGIN, TEXT, UNIT};
use crate::notify;
use crate::preferences;
use crate::shown::Showing;
use asked::Asked;
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, Keystroke, ParentElement, Render, ScrollHandle, StatefulInteractiveElement, Styled, Subscription,
    Window, div,
};
use gpui_component::input::{Input, InputEvent, InputState};
use lithium_client::client::{Notice, Part, Ticket};
use lithium_client::data::MachineKind;
use lithium_client::machine::Machine;
use lithium_client::settings::adding::Add;
use lithium_client::settings::configuration::Action as ConfigAction;
use lithium_client::settings::environment::Edit;
use lithium_client::settings::projects::ProjectRow;
use lithium_client::settings::{
    self, Apart, ChartRow, Choice, Fit, General, Host, Manage, OwnColors, Providers, SEARCH_ASKS, STARTUP_CHECK_AFTER,
    Section, Step,
};
use logins::SigningIn;
use machine_page::{MachinePage, Prompt, Typed};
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
    /// The row marked while no page shows: none for the first.
    at: Option<Mark>,
    /// The row marked on a page: none for the first, or the one a search found.
    cursor: Option<Act>,
    /// Whether the shared preferences show the group's defaults, rather than this machine's.
    group_defaults: bool,
    /// What the dialog says under its rows until the next key.
    said: Option<String>,
    asked: Asked,
    logins: settings::logins::Logins<Ticket>,
    /// What came of the last refresh of each machine's providers.
    refreshed: HashMap<Machine, Result<(), String>>,
    /// A page of one machine's, where it shows in place of the providers' page.
    within: Option<Box<dyn MachinePage>>,
    /// The page and row that put up a dialog in Settings' place, marked again when that dialog goes back to the page.
    left_from: Option<(Section, Act)>,
    updates: updates::Updates,
    configuration: configuration::Configuration,
    projects: projects::Projects,
    scroll: ScrollHandle,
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
    /// The rows shown now: what the search finds, or the page's.
    fn lines(&self, cx: &App) -> Vec<Line> {
        match self.page {
            None => settings::search(&self.search.read(cx).value(), |section| self.page_lines(section, cx)),
            Some(Section::Providers | Section::Accounts) if let Some(page) = &self.within => page.lines(cx),
            Some(Section::Projects) => self.projects.lines(cx),
            Some(page) => self.page_lines(page, cx),
        }
    }

    fn page_lines(&self, page: Section, cx: &App) -> Vec<Line> {
        let snapshot = Daemons::global(cx).snapshot();
        match page {
            Section::General => {
                let (theme, themes) = Look::global(cx).theme();
                let listed = snapshot.machines_listed();
                let profile = listed.as_ref().and_then(|group| group.preferences.as_deref());
                let presets = listed.as_ref().map(|group| group.presets.clone()).unwrap_or_default();
                let notify = notify::mode(cx);
                let modes = lithium_client::notify::Mode::ALL.into_iter().map(|mode| Line::Choice {
                    mark: Mark::Act(Act::Notify(mode)),
                    name: mode.label().to_owned(),
                    said: String::new(),
                    chosen: mode == notify,
                });
                let notifications = [Line::setting("Thread notifications")].into_iter().chain(modes).collect();
                let page = General {
                    theme,
                    themes: &themes,
                    own_colors: OwnColors { label: "Desktop", said: "The desktop's light or dark appearance" },
                    lane: "About ninety characters. The default",
                    notifications,
                    profile,
                    presets: &presets,
                    group_defaults: self.group_defaults,
                    in_force: preferences::in_force(cx),
                };
                settings::general(page, &DesktopFit)
            }
            Section::Threads => match snapshot.offer(Machine::HERE) {
                Some(offer) => settings::threads(offer.default_mode, offer.agents_start_fast),
                None => vec![Line::Said("Asking the daemon…".to_owned())],
            },
            Section::Accounts => self.logins.lines(&hosts(cx), &self.asked.sign_ins, &DesktopFit),
            Section::Providers => {
                let hosts = hosts(cx);
                let on = Showing::global(cx).machine();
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
            Section::Configuration => self.configuration.lines(&hosts(cx)),
            Section::Projects => projects::page(cx),
            // Put up in Settings' place as the page opens.
            Section::Keybindings
            | Section::Archive
            | Section::Environments
            | Section::ScheduledTasks
            | Section::SourceControl => Vec::new(),
        }
    }

    fn title(&self, cx: &App) -> String {
        match self.page {
            None => "Settings".to_owned(),
            Some(Section::Providers | Section::Accounts) if let Some(page) = &self.within => page.title(cx),
            Some(Section::Accounts) if self.logins.showing() => "Private sign-in".into(),
            Some(Section::Configuration) => self.configuration.title(),
            Some(Section::Updates) if let Some(name) = self.updates.detail_title() => format!("Updates / {name}"),
            Some(Section::Projects) if let Some(title) = self.projects.title(cx) => title,
            Some(section) => section.name().to_owned(),
        }
    }

    /// The row marked now, among `marks`: as kept, where it still shows; and else on a page the setting a search
    /// found, or the value chosen, and else the first.
    fn marked(&self, lines: &[Line]) -> Option<Mark> {
        let stops = Line::stops(lines);
        let stops_at = |mark: &Mark| stops.iter().any(|stop| stop.holds(*mark));
        let kept = match self.page {
            None => self.at,
            Some(_) => self.cursor.map(Mark::Act),
        };
        if let Some(kept) = kept.filter(stops_at) {
            return Some(kept);
        }
        if self.page.is_some() {
            let found = self.at.and_then(|found| settings::opens_at(found, lines)).map(Mark::Act);
            let chosen = lines.iter().find_map(|line| match line {
                Line::Buttons { buttons, .. } => buttons.first().map(|(mark, _)| *mark),
                Line::Choice { mark: mark @ Mark::Act(Act::Chose(Choice::Provider(..))), .. } => Some(*mark),
                Line::Choice { mark: mark @ Mark::Act(Act::Configure(action)), .. } if action.marked_first() => {
                    Some(*mark)
                }
                Line::Choice {
                    mark:
                        mark @ Mark::Act(Act::Updates(updates::Act::Manage(
                            Manage::Check(Some(_)) | Manage::Install(Some(_)),
                        ))),
                    ..
                } => Some(*mark),
                Line::Choice { mark, chosen: true, .. } => Some(*mark),
                _ => None,
            });
            if let Some(mark) = found.or(chosen).filter(stops_at) {
                return Some(mark);
            }
        }
        settings::first(&stops)
    }

    fn put(&mut self, mark: Mark) {
        match mark {
            Mark::Section(_) | Mark::Setting(..) => self.at = Some(mark),
            Mark::Act(act) => self.cursor = Some(act),
        }
    }

    /// The mark goes `down` rows, or `along` the buttons of the row it is at, and where that row is a setting's
    /// values the next of them is chosen.
    fn step(&mut self, down: isize, along: isize, window: &mut Window, cx: &mut Context<Self>) {
        let lines = self.lines(cx);
        let Some(step) = settings::stepped(&Line::stops(&lines), self.marked(&lines), down, along) else { return };
        match step {
            Step::Choose(mark) => {
                self.said = None;
                self.put(mark);
                self.choose(mark, window, cx);
            }
            Step::To(mark) => {
                self.put(mark);
                let Some(mut row) = lines.iter().position(|line| line.holds(mark)) else { return };
                // Going up, the heading and notes over the row come into view with it.
                while down < 0 && row > 0 && lines[row - 1].stop().is_none() {
                    row -= 1;
                }
                self.scroll.scroll_to_item(row);
            }
        }
    }

    /// The page opens, or the view apart shows in Settings' place.
    fn enter(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        self.at = Some(Mark::Section(section));
        (self.page, self.cursor, self.within) = (Some(section), None, None);
        self.projects.put_away(cx);
        self.follow_logins(cx);
        if section == Section::Projects {
            self.projects.entered(cx);
        }
        self.scroll.scroll_to_item(0);
        window.focus(&self.focus, cx);
        if section == Section::Configuration {
            self.configuration.open(cx);
        }
        if let Some(apart) = section.apart() {
            let opening = match apart {
                Apart::Keys => Opening::Plain(DialogKind::Keys),
                Apart::Schedules => Opening::Plain(DialogKind::Schedules),
                Apart::Linear => Opening::LinearKey,
                Apart::Machines => Opening::Plain(DialogKind::Machines),
                // The projects list shows it, with the keys, as Settings goes.
                Apart::Archived => {
                    cx.emit(Ask::Close);
                    cx.emit(Ask::Say(Word::Archive));
                    return;
                }
            };
            cx.emit(Ask::PutUp(opening));
        }
    }

    /// The first page again, with what was typed.
    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.asked.sign_ins.hide();
        if self.page == Some(Section::Updates)
            && let Some(parent) = self.updates.back()
        {
            self.cursor = Some(parent.into());
            let marked = self.cursor.map(Mark::Act);
            if let Some(row) = self.lines(cx).iter().position(|line| marked.is_some_and(|m| line.holds(m))) {
                self.scroll.scroll_to_item(row);
            }
            return;
        }
        if let Some(page) = self.within.take() {
            self.cursor = Some(Act::Chose(page.opened_by()));
            self.follow_logins(cx);
            return;
        }
        self.logins.close(&mut SigningIn::new(cx));
        (self.page, self.cursor, self.group_defaults) = (None, None, false);
        self.projects.put_away(cx);
        let focus = self.search.focus_handle(cx);
        window.focus(&focus, cx);
    }

    fn choose(&mut self, mark: Mark, window: &mut Window, cx: &mut Context<Self>) {
        match mark {
            Mark::Section(section) => {
                self.enter(section, window, cx);
                if section == Section::Updates
                    && let Some(marked) = self.updates.entered(cx)
                {
                    self.cursor = Some(marked.into());
                }
            }
            found @ Mark::Setting(section, _) => {
                self.enter(section, window, cx);
                self.at = Some(found);
            }
            Mark::Act(act) => {
                self.cursor = Some(act);
                self.act(act, window, cx);
            }
        }
    }

    fn act(&mut self, act: Act, window: &mut Window, cx: &mut Context<Self>) {
        self.forget_asked();
        match act {
            Act::Chose(Choice::EditGroup(group)) => self.group_defaults = group,
            Act::Chose(Choice::Theme(choice)) => look::choose(choice, cx),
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
                self.open_within(Box::new(proxies::Proxies::new(machine, window, cx)));
            }
            Act::Chose(Choice::Writer) => {
                self.left_from = self.page.map(|page| (page, act));
                cx.emit(Ask::PutUp(Opening::Plain(DialogKind::Writer)));
            }
            Act::Chose(Choice::Connect(machine)) => {
                if let Some(client) = Daemons::global(cx).client() {
                    client.connect(machine);
                }
            }
            Act::Chose(choice) => {
                if let Some(said) = self.asked.ask(choice, self.group_defaults, cx) {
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
            Act::Adding(add) => {
                let focus = self.focus.clone();
                self.said = self.projects.add(add, &mut self.cursor, &focus, window, cx);
            }
        }
        let _ = window;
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

    /// The page shows in place of the providers' page, its first row marked.
    fn open_within(&mut self, page: Box<dyn MachinePage>) {
        self.asked.sign_ins.hide();
        (self.within, self.cursor) = (Some(page), None);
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

    /// Buttons side by side, the one `filled` in the accent, a click on one choosing it.
    fn buttons(&self, buttons: &[(Mark, String)], filled: Option<usize>, cx: &mut Context<Self>) -> Div {
        let (marks, labels): (Vec<Mark>, Vec<String>) = buttons.iter().cloned().unzip();
        let clicked = move |settings: &mut Self, at: usize, window: &mut Window, cx: &mut Context<Self>| {
            settings.said = None;
            settings.put(marks[at]);
            settings.choose(marks[at], window, cx);
            cx.notify();
        };
        dialog::buttons(labels, filled, clicked, cx)
    }

    fn row(&self, at: usize, line: &Line, marked: Option<Mark>, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        match line {
            Line::Heading(text) => dialog::heading(text.clone()).into_any_element(),
            Line::Setting { name, source } => {
                let label = source.as_ref().map_or_else(|| name.clone(), |source| format!("{name} · {source}"));
                dialog::heading(label).into_any_element()
            }
            Line::Status { name, said } => dialog::note(format!("{name}   {said}"), cx).into_any_element(),
            Line::Chart { columns, rows } => chart(columns, rows, cx).into_any_element(),
            Line::Buttons { buttons, said } => {
                // The mark is on the row, as on any row, and the fill is the button Enter takes there.
                let on = buttons.iter().position(|(mark, _)| Some(*mark) == marked);
                div()
                    .pl(MARGIN + UNIT * 5.)
                    .pr(MARGIN)
                    .py(UNIT)
                    .flex()
                    .items_center()
                    .gap(MARGIN)
                    .when(on.is_some(), |row| row.bg(Look::global(cx).colors.highlight))
                    .child(self.buttons(buttons, on, cx))
                    .child(div().text_color(Look::global(cx).colors.muted).child(said.clone()))
                    .into_any_element()
            }
            Line::Values { name, values, chosen } => {
                // The mark is on the row, as on any row, and the fill is the value in force.
                let on = marked.is_some_and(|marked| line.holds(marked));
                div()
                    .pl(MARGIN + UNIT * 5.)
                    .pr(MARGIN)
                    .py(UNIT)
                    .flex()
                    .items_center()
                    .gap(MARGIN)
                    .when(on, |row| row.bg(Look::global(cx).colors.highlight))
                    .when(!name.is_empty(), |row| row.child(div().w(VALUES_NAME).flex_none().child(name.clone())))
                    .child(self.buttons(values, *chosen, cx))
                    .into_any_element()
            }
            Line::Said(text) if text.is_empty() => div().h(UNIT * 2.).into_any_element(),
            Line::Said(text) => dialog::note(text.clone(), cx).into_any_element(),
            Line::Choice { mark, name, said, chosen } => {
                let mark = *mark;
                let (name, under) = match (mark, &self.within) {
                    (Mark::Act(act), Some(page)) => page.row(act, name, said, window, cx),
                    _ => (dialog::valued(*chosen, name.clone(), said.clone(), cx), Vec::new()),
                };
                dialog::row(("setting", at), Some(mark) == marked, name, None, cx)
                    .children(under)
                    .on_click(cx.listener(move |settings, _, window, cx| {
                        settings.said = None;
                        settings.put(mark);
                        settings.choose(mark, window, cx);
                        cx.notify();
                    }))
                    .into_any_element()
            }
        }
    }
}

/// What a row of a setting's values is named, as wide for each such row so that their buttons begin together.
const VALUES_NAME: gpui::Pixels = gpui::px(96.);

/// A chart among the rows, set in to where their names begin, each column as wide as what it holds. What a row says
/// after its cells takes a last column, from where the cells it has end.
fn chart(columns: &[String], rows: &[ChartRow], cx: &App) -> Div {
    let look = Look::global(cx);
    let muted = look.colors.muted;
    let heads = columns.iter().map(|head| div().text_color(muted).child(head.clone()));
    let cells = rows.iter().flat_map(|row| {
        let cells = row.cells.iter().enumerate().map(|(at, cell)| {
            div()
                .when(at > 0, |cell| cell.font_family(look.mono.clone()).text_size(look::SMALL))
                .when(cell == "-", |cell| cell.text_color(muted))
                .child(cell.clone())
        });
        let short = (columns.len() - row.cells.len().min(columns.len())) as u16;
        cells.chain([div().col_span(short + 1).text_color(muted).child(row.said.clone())])
    });
    div()
        .pl(MARGIN + UNIT * 5.)
        .pr(MARGIN)
        .grid()
        .grid_cols_max_content(columns.len() as u16 + 1)
        .gap_x(MARGIN)
        .line_height(LINE)
        .children(heads)
        .child(div())
        .children(cells)
}

/// Each machine of the group, this one first, with the providers its daemon offers once it is up and its list is held.
fn hosts(cx: &App) -> Vec<Host> {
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
        matches!(command, Command::Settings | Command::Updates)
            || command == Command::SignIn && logins::agent(cx).is_some()
    }

    fn run(&mut self, command: Command, _window: &mut Window, cx: &mut Context<Self>) {
        match command {
            Command::SignIn => {
                if let Some((machine, agent)) = logins::agent(cx) {
                    cx.emit(Ask::PutUp(Opening::SignIn(machine, agent)));
                }
            }
            Command::Settings => cx.emit(Ask::PutUp(Opening::Settings(Section::General))),
            Command::Updates => cx.emit(Ask::PutUp(Opening::Settings(Section::Updates))),
            _ => {}
        }
    }

    fn opened(&mut self, opening: &Opening, window: &mut Window, cx: &mut Context<Self>) {
        if *opening == Opening::Plain(DialogKind::Settings) {
            // Back from a view a section put up in Settings' place: the first page again, as it was left.
            self.page = None;
            let focus = self.search.focus_handle(cx);
            window.focus(&focus, cx);
            cx.notify();
            return;
        }
        preferences::read_again(cx);
        notify::read_again(cx);
        (self.page, self.cursor, self.group_defaults, self.said, self.within) = (None, None, false, None, None);
        self.projects.put_away(cx);
        self.configuration.put_away();
        self.refreshed.clear();
        self.search.update(cx, |search, cx| search.set_value("", window, cx));
        self.at = None;
        let left_from = self.left_from.take();
        if let Opening::Settings(section) = opening {
            self.at = Some(Mark::Section(*section));
            if *section != Section::General {
                self.enter(*section, window, cx);
            }
            if let Some((_, act)) = left_from.filter(|(page, _)| page == section) {
                self.cursor = Some(act);
            }
            if *section == Section::Updates
                && let Some(marked) = self.updates.opened(cx)
            {
                self.cursor = Some(marked.into());
            }
        }
        if let Opening::SignIn(machine, agent) = opening {
            let host = hosts(cx).into_iter().find(|host| host.machine == *machine);
            let result = host
                .as_ref()
                .ok_or("Could not reach this machine.")
                .and_then(|host| self.logins.sign_in(host, agent, &mut SigningIn::new(cx)));
            self.enter(Section::Accounts, window, cx);
            self.said = result.err().map(str::to_owned);
        }
        if let Opening::MachineUpdates(machine) = opening {
            self.enter(Section::Updates, window, cx);
            self.updates.entered(cx);
            self.updates.show_machine(machine.clone());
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
        if self.logins.showing() {
            self.login_key(keystroke, cx);
            cx.notify();
            return true;
        }
        if self.page == Some(Section::Projects) {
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
        if self.page == Some(Section::Configuration)
            && let Some(taken) = self.configuration_key(keystroke, window, cx)
        {
            cx.notify();
            return taken;
        }
        if keystroke.modifiers.modified() && !keystroke.modifiers.shift {
            return false;
        }
        let taken = match keystroke.key.as_str() {
            "up" => {
                self.step(-1, 0, window, cx);
                true
            }
            "down" => {
                self.step(1, 0, window, cx);
                true
            }
            "left" | "right" if self.page.is_some() => {
                self.step(0, if keystroke.key == "left" { -1 } else { 1 }, window, cx);
                true
            }
            "enter" => {
                self.said = None;
                let lines = self.lines(cx);
                let marked = self.marked(&lines);
                // The arrows choose among a setting's values, so Enter has nothing to choose at a row of them.
                if let Some(mark) = marked.filter(|_| settings::values(&Line::stops(&lines), marked).is_none()) {
                    self.choose(mark, window, cx);
                }
                true
            }
            "escape" => {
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

    /// What it held only while it showed goes: a checkout's environment, with anything typed in it.
    fn put_away(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.asked.sign_ins.hide();
        self.logins.close(&mut SigningIn::new(cx));
        if self.page == Some(Section::Accounts) {
            self.page = None;
        }
        self.projects.put_away(cx);
    }

    fn hints(&self, cx: &App) -> Vec<Hint> {
        if let Some(hints) = self.logins.hints() {
            return hints;
        }
        if self.page == Some(Section::Configuration)
            && let Some(hints) = self.configuration.hints()
        {
            return hints;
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
            && let Some(hints) = self.projects.hints(self.cursor)
        {
            return hints;
        }
        let stops = Line::stops(&lines);
        let values = settings::values(&stops, marked).is_some();
        let enter = match marked {
            Some(_) if values => None,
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
        let own = self.within.as_ref().map(|page| page.hints(act, cx)).unwrap_or_default();
        let choose = values.then(|| Hint::own("←→", "choose"));
        let movement = Hint::own(settings::arrows(&stops, marked), "move");
        enter.into_iter().chain(choose).chain(own).chain([escape, movement]).collect()
    }

    fn focus(&self, cx: &App) -> Option<FocusHandle> {
        if let Some(field) = self.within.as_ref().and_then(|page| page.field_focus(cx)) {
            return Some(field);
        }
        if let Some(field) = self.configuration.field_focus(cx).filter(|_| self.page == Some(Section::Configuration)) {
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

    fn heard(&mut self, heard: Heard, _window: &mut Window, cx: &mut Context<Self>) {
        match heard {
            Heard::Notice(Notice::Answered { ticket, outcome, .. }) => {
                self.login_answer(*ticket, outcome, cx);
                if self.projects.heard_adding(*ticket, outcome, &mut self.cursor, cx) {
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
            Heard::Notice(Notice::Dropped { machine, .. }) => {
                self.asked.sign_ins.disconnected(*machine);
                self.follow_logins(cx);
                cx.notify();
            }
            Heard::Notice(Notice::Changed(Part::Group | Part::Offers | Part::Machines | Part::Models | Part::List))
            | Heard::Link
            | Heard::Word(Word::Preferences) => {
                self.updates.followed(self.page == Some(Section::Updates), cx);
                self.follow_logins(cx);
                if matches!(self.page, Some(Section::Providers | Section::Accounts)) {
                    self.asked.follow(&hosts(cx), cx);
                }
                if self.page == Some(Section::Configuration) {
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
                if let Some(said) = self.projects.confirmed(cx) {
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
        if let Some(found) = self.updates.found_moved() {
            cx.emit(Ask::Say(Word::UpdatesFound(found)));
        }
    }
}

impl Feature for Settings {
    const PLACE: Place = Place::Dialog;

    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(SEARCH_ASKS));
        let typed = cx.subscribe(&search, |settings: &mut Self, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                // What the search lists has changed, so its first row is marked.
                settings.at = None;
                settings.scroll.scroll_to_item(0);
                cx.notify();
            }
        });
        // An app that takes the place of one an update replaced has just been updated, as the terminal interface's has.
        if preferences::startup_check(cx).is_some() && !crate::reopen::resumes(cx) {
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
            at: None,
            cursor: None,
            group_defaults: false,
            said: None,
            asked: Asked::default(),
            logins: Default::default(),
            refreshed: HashMap::new(),
            within: None,
            left_from: None,
            updates: updates::Updates::default(),
            configuration: configuration::Configuration::new(window, cx),
            projects: projects::Projects::default(),
            scroll: ScrollHandle::new(),
            _typed: typed,
        }
    }
}

impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = Look::global(cx).colors;
        let lines = self.lines(cx);
        let marked = self.marked(&lines);
        let rows: Vec<AnyElement> =
            lines.iter().enumerate().map(|(at, line)| self.row(at, line, marked, window, cx)).collect();
        // A field over the rows, as the palette sets its own, with what it asks for said under it.
        let asked = |question: Option<String>, typed: AnyElement, about: Option<&'static str>| {
            let line = div()
                .flex()
                .items_center()
                .gap(UNIT * 2.)
                .children(question.map(|question| div().flex_none().line_height(LINE).child(question)))
                .child(div().flex_1().min_w_0().child(typed));
            div()
                .px(MARGIN)
                .pb(UNIT * 2.)
                .border_b_1()
                .border_color(colors.border)
                .child(line)
                .children(about.map(|about| look::note(about, cx)))
        };
        let field = |input: &Entity<InputState>| Input::new(input).appearance(false).into_any_element();
        let search = self.page.is_none().then(|| asked(None, field(&self.search), None));
        let prompt = self.within.as_ref().and_then(|page| page.prompt(cx));
        let prompt = prompt.map(|Prompt { question, typed, about }| {
            let typed = match typed {
                Typed::Field(input) => field(input),
                // As tall and as far in as the field it stands in for, so the rows under it stay put from one
                // question to the next.
                Typed::Masked(mask) => {
                    let shown = div().h(UNIT * 8.).px(UNIT * 2.5).flex().items_center().truncate();
                    shown.child(format!("{mask}▏")).into_any_element()
                }
            };
            asked(Some(question), typed, about)
        });
        let configuring = self.page == Some(Section::Configuration);
        let folder = self.configuration.field().filter(|_| configuring).map(|input| asked(None, field(input), None));
        let body = match self.page {
            Some(Section::Projects) => self.projects.body(cx),
            _ => None,
        };
        let list = div()
            .id("settings-rows")
            .max_h(window.viewport_size().height * 0.6)
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .pb(UNIT * 2.)
            .children(body.is_none().then_some(rows).into_iter().flatten())
            .children(body);
        let error = self.configuration.error().filter(|_| configuring);
        let said = self.said.as_ref().or(error).map(|said| dialog::said(said.clone(), cx).text_color(colors.warning));
        dialog::frame(self.title(cx), None::<gpui::SharedString>, cx)
            .track_focus(&self.focus)
            .text_size(TEXT)
            .children(search)
            .children(prompt)
            .child(list)
            .children(folder)
            .children(said)
    }
}
