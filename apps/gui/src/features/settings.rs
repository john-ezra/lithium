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
use crate::look::{self, CHOICE, DETAIL, LINE, Look, MARGIN, SMALL, SMALL_CODE, SMALL_LINE, TEXT, UNIT, tabular};
use crate::notify;
use crate::parts::{self, Icon, Lit};
use crate::preferences;
use crate::shown::Showing;
use asked::Asked;
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement,
    IntoElement, Keystroke, ParentElement, Pixels, Render, ScrollHandle, Stateful, StatefulInteractiveElement, Styled,
    Subscription, Window, div, px, relative,
};
use gpui_component::input::{InputEvent, InputState};
use lithium_client::client::{Notice, Part, Ticket};
use lithium_client::data::MachineKind;
use lithium_client::machine::Machine;
use lithium_client::settings::adding::Add;
use lithium_client::settings::configuration::Action as ConfigAction;
use lithium_client::settings::environment::Edit;
use lithium_client::settings::projects::ProjectRow;
use lithium_client::settings::{
    self, Apart, ChartRow, Choice, Fit, General, Host, Manage, Providers, SEARCH_ASKS, STARTUP_CHECK_AFTER, Section,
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

/// The most a page of Settings runs down before it scrolls: more than a dialog's rows do ([`dialog::TALL`]), so that
/// the first page shows every section where the window has the room for them.
const TALL: Pixels = px(560.);

/// The most of a row's width its name takes, so that what is said of it, or its values, keep the rest.
const NAMED: f32 = 0.5;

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
                let modes = lithium_client::notify::Mode::ALL;
                let notifications = vec![
                    Line::setting("Thread notifications"),
                    Line::values(
                        "",
                        modes.map(|mode| (Mark::Act(Act::Notify(mode)), mode.label().to_owned())).into(),
                        modes.iter().position(|mode| *mode == notify),
                    ),
                ];
                let page = General {
                    theme,
                    themes: &themes,
                    own_colors: "Desktop",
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
                // A page that begins with buttons begins at them, where the mark comes to their row.
                Line::Buttons { .. } => settings::first(&stops),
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

    /// The mark goes `down` rows, or `along` the buttons of the row it is at.
    fn step(&mut self, down: isize, along: isize, cx: &mut Context<Self>) {
        let lines = self.lines(cx);
        let Some(mark) = settings::stepped(&Line::stops(&lines), self.marked(&lines), down, along) else { return };
        self.put(mark);
        let Some(mut row) = lines.iter().position(|line| line.holds(mark)) else { return };
        // Going up, the heading and notes over the row come into view with it.
        while down < 0 && row > 0 && lines[row - 1].stop().is_none() {
            row -= 1;
        }
        self.scroll.scroll_to_item(drawn_at(&lines, row));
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
            let lines = self.lines(cx);
            if let Some(row) = lines.iter().position(|line| marked.is_some_and(|m| line.holds(m))) {
                self.scroll.scroll_to_item(drawn_at(&lines, row));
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
                // A choice that takes its own button away leaves the mark at another of its row.
                let stays = match act {
                    Act::Chose(choice) if choice.leaves() => settings::landing(&Line::stops(&self.lines(cx)), mark),
                    _ => None,
                };
                self.cursor = match stays {
                    Some(Mark::Act(stays)) => Some(stays),
                    _ => Some(act),
                };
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

    /// A setting's row, set in as the names of rows are: what it is named, with where its value comes from under
    /// that, and at the row's right its values as buttons, a click on one choosing it. The one the mark is at is
    /// filled, and the one `in_force` is filled dimly where it is another. A row with no name begins with its
    /// buttons, and what is said of them follows them. The row is `at` among the rows, which tells its buttons from
    /// those of another row, so that a click reaches the one under it.
    fn setting(
        &self,
        at: usize,
        (name, source): (&str, Option<&str>),
        values: Option<&Line>,
        marked: Option<Mark>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let tones = Look::global(cx).tones;
        let named = (!name.is_empty()).then(|| {
            let source = source.map(|source| dialog::beside(source.to_owned(), Lit::No, cx).truncate());
            let name = div().truncate().text_color(tones.rest).child(name.to_owned());
            div().flex_none().max_w(relative(NAMED)).child(name).children(source)
        });
        let row = div()
            .id(("buttons", at))
            .flex_none()
            .min_h(CHOICE)
            .pl(dialog::set_in())
            .pr(MARGIN)
            .py(UNIT)
            .flex()
            .items_center()
            .gap(MARGIN)
            .line_height(LINE);
        let Some(Line::Buttons { buttons, in_force, said, .. }) = values else { return row.children(named) };
        let (marks, labels): (Vec<Mark>, Vec<String>) = buttons.iter().cloned().unzip();
        let chosen = marks.iter().position(|mark| Some(*mark) == marked);
        let clicked = move |settings: &mut Self, at: usize, window: &mut Window, cx: &mut Context<Self>| {
            settings.said = None;
            settings.put(marks[at]);
            settings.choose(marks[at], window, cx);
            cx.notify();
        };
        let values = parts::values(labels, chosen, *in_force, clicked, cx);
        // Beside a name they stand at the row's right, and wrap there where the row is too narrow for them.
        let values = if named.is_some() { values.flex_1().min_w_0().justify_end() } else { values };
        let said = (!said.is_empty()).then(|| dialog::giving_way(div().text_color(tones.note).child(said.clone())));
        row.children(named).child(values).children(said)
    }

    /// The row of the line `at`. A setting's name takes the values under it onto its own row ([`joins`]).
    fn row(
        &self,
        at: usize,
        lines: &[Line],
        marked: Option<Mark>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match &lines[at] {
            Line::Heading(text) => {
                let heading = dialog::heading(text.clone(), cx);
                if at == 0 { heading } else { dialog::ruled(heading, cx) }.into_any_element()
            }
            Line::Setting { name, source } => {
                let values = lines.get(at + 1).filter(|_| joins(lines, at + 1));
                self.setting(at, (name, source.as_deref()), values, marked, cx).into_any_element()
            }
            Line::Buttons { name, .. } => {
                self.setting(at, (name, None), Some(&lines[at]), marked, cx).into_any_element()
            }
            Line::Status { name, said } => status(name, said, cx).into_any_element(),
            Line::Chart { columns, rows } => chart(columns, rows, cx).into_any_element(),
            Line::Said(text) if text.is_empty() => div().flex_none().h(UNIT * 2.).into_any_element(),
            Line::Said(text) => dialog::note(text.clone(), cx).into_any_element(),
            Line::Choice { mark, name, said, chosen } => {
                let mark = *mark;
                let on = dialog::lit(Some(mark) == marked);
                let valued = |in_force| dialog::valued(on, in_force, name.clone(), said.clone(), cx);
                let (name, under) = match (mark, &self.within) {
                    (Mark::Act(act), Some(page)) => page.row(act, name, said, on, window, cx),
                    // A section, and a setting found on one, behind the section's icon.
                    (Mark::Section(section) | Mark::Setting(section, _), _) => {
                        let icon = parts::icon(icon(section), on.ink(cx)).mr(UNIT);
                        (dialog::led(Some(icon), on, name.clone(), said.clone(), cx), Vec::new())
                    }
                    // A provider is on or off, and the row turns it.
                    (Mark::Act(Act::Chose(Choice::Provider(..))), _) => {
                        (switched(valued(false), *chosen, cx), Vec::new())
                    }
                    _ => (valued(*chosen), Vec::new()),
                };
                dialog::row(("setting", at), on, name, None, cx)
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

/// Whether the line `at` is the values of the setting named over it, which are drawn on that setting's row.
fn joins(lines: &[Line], at: usize) -> bool {
    let Some(over) = at.checked_sub(1) else { return false };
    matches!((&lines[over], &lines[at]), (Line::Setting { .. }, Line::Buttons { name, .. }) if name.is_empty())
}

/// Which of the rows drawn holds the line `at`, for what scrolls a line into view.
fn drawn_at(lines: &[Line], at: usize) -> usize {
    at - (1..=at).filter(|at| joins(lines, *at)).count()
}

/// The icon of a section, before its name where the sections are listed.
fn icon(section: Section) -> Icon {
    match section {
        Section::General => Icon::Interface,
        Section::Updates => Icon::Updates,
        Section::Keybindings => Icon::Keybindings,
        Section::Providers => Icon::Providers,
        Section::Accounts => Icon::Accounts,
        Section::Configuration => Icon::Library,
        Section::Threads => Icon::Threads,
        Section::ScheduledTasks => Icon::Schedules,
        Section::Projects => Icon::Folder,
        Section::SourceControl => Icon::Issue,
        Section::Environments => Icon::Machines,
        Section::Archive => Icon::Archive,
    }
}

/// A row's `name` with a switch at the row's right, `on` or off: a setting that the row itself turns.
fn switched(name: Div, on: bool, cx: &App) -> Div {
    div().flex().items_center().gap(UNIT * 4.).child(name.flex_1().min_w_0()).child(parts::switch(on, cx))
}

/// A name and what is said of it, which takes no key: set in as the names of rows are, and as high as a row.
fn status(name: &str, said: &str, cx: &App) -> Div {
    let rest = Look::global(cx).tones.rest;
    div()
        .flex_none()
        .h(CHOICE)
        .pl(dialog::set_in())
        .pr(MARGIN)
        .flex()
        .items_center()
        .child(div().flex_none().max_w(relative(NAMED)).truncate().text_color(rest).child(name.to_owned()))
        .child(dialog::giving_way(dialog::beside(said.to_owned(), Lit::No, cx).pl(UNIT * 2.5)))
}

/// A chart among the rows, set in to where their names begin, each column as wide as what it holds, with a hairline
/// under what heads the columns. What a row says after its cells takes a last column, from where the cells it has
/// end.
fn chart(columns: &[String], rows: &[ChartRow], cx: &App) -> Div {
    let look = Look::global(cx);
    let tones = look.tones;
    let across = columns.len() as u16 + 1;
    let heads = columns.iter().map(|head| div().text_size(SMALL).text_color(tones.note).child(head.clone()));
    let cells = rows.iter().flat_map(|row| {
        let cells = row.cells.iter().enumerate().map(|(at, cell)| {
            let figure = |cell: Div| cell.font_family(look.mono.clone()).text_size(SMALL_CODE).font_features(tabular());
            div().text_color(if cell == "-" { tones.note } else { tones.rest }).when(at > 0, figure).child(cell.clone())
        });
        let short = (columns.len() - row.cells.len().min(columns.len())) as u16;
        cells.chain([div().col_span(short + 1).text_color(tones.note).child(row.said.clone())])
    });
    div()
        .flex_none()
        .pl(dialog::set_in())
        .pr(MARGIN)
        .py(UNIT)
        .grid()
        .grid_cols_max_content(across)
        .gap_x(MARGIN * 1.5)
        .line_height(DETAIL)
        .children(heads)
        .child(div())
        .child(parts::rule(cx).col_span(across))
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
                self.step(-1, 0, cx);
                true
            }
            "down" => {
                self.step(1, 0, cx);
                true
            }
            "left" | "right" if self.page.is_some() => {
                self.step(0, if keystroke.key == "left" { -1 } else { 1 }, cx);
                true
            }
            "enter" => {
                self.said = None;
                let lines = self.lines(cx);
                if let Some(mark) = self.marked(&lines) {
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
        let enter = match marked {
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
        let movement = Hint::own(settings::arrows(&stops, marked), "move");
        enter.into_iter().chain(own).chain([escape, movement]).collect()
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
        let drawn = (0..lines.len()).filter(|at| !joins(&lines, *at));
        let rows: Vec<AnyElement> = match lines.iter().all(|line| matches!(line, Line::Said(_))) {
            // A page that only says something, as that it waits on the daemon, says it in place of rows.
            true => lines.iter().map(|line| said_alone(line, cx)).collect(),
            false => drawn.map(|at| self.row(at, &lines, marked, window, cx)).collect(),
        };
        // What a page asks, over its rows: the question, the field it is answered in, and what is asked for.
        let asked = |question: String, field: Div, about: Option<&'static str>| {
            let question = div().px(MARGIN).line_height(LINE).child(question);
            let about = about.map(|about| dialog::beside(about, Lit::No, cx).px(MARGIN).line_height(SMALL_LINE));
            div()
                .flex_none()
                .pt(UNIT)
                .pb(UNIT * 2.)
                .flex()
                .flex_col()
                .gap(UNIT * 2.)
                .child(question)
                .child(field)
                .children(about)
        };
        let search = self.page.is_none().then(|| dialog::field(Icon::Search, &self.search, cx));
        let prompt = self.within.as_ref().and_then(|page| page.prompt(cx));
        let prompt = prompt.map(|Prompt { question, typed, about }| {
            let field = match typed {
                Typed::Field(input) => dialog::typed(input, true, cx),
                Typed::Masked(mask) => dialog::hidden(mask, colors.foreground, cx),
            };
            asked(question, field, about)
        });
        let configuring = self.page == Some(Section::Configuration);
        let folder = self.configuration.field().filter(|_| configuring);
        let folder = folder.map(|input| div().flex_none().py(UNIT * 2.).child(dialog::typed(input, true, cx)));
        let body = match self.page {
            Some(Section::Projects) => self.projects.body(cx),
            _ => None,
        };
        let list = dialog::list("settings-rows", &self.scroll)
            .max_h(TALL)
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

/// A line of a page that only says something: at the dialog's margin, where a page's rows would begin.
fn said_alone(line: &Line, cx: &App) -> AnyElement {
    match line {
        Line::Said(text) if !text.is_empty() => dialog::said(text.clone(), cx).into_any_element(),
        _ => div().into_any_element(),
    }
}
