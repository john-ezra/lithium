mod configuration;
mod environment;
mod updates;
use configuration::{Action as ConfigAction, AgentSettings};
use environment::{Edit, Environment};

use crate::chooser::{ChooserLine, draw_choices, mode_name};
use crate::click::{Clicks, PointerAction, RowClick};
use crate::confirm::Confirm;
use crate::dialog;
use crate::dialogs::{Dialog, DialogOutcome, DialogSurroundings};
use crate::feature::{Answer, Ask, Context, Feature, Listed, Model, SaidIn};
use crate::fit::{cut_end, one_line, shown_reason, wrapped};
use crate::frame::{LANE, Room};
use crate::home::Preferences;
use crate::keys_line::KeysLine;
use crate::list::{List, REMOVE_DROPPED};
use crate::notify;
use crate::theme::{self, Themed};
use crate::window::Window;
use lithium_client::daemons::Ticket;
use lithium_client::data::{Account, AccountChange, DefaultModel, Defaults, Project, RuntimeMode, Writer};
use lithium_client::data::{PreferenceAction, Profile, Values};
use lithium_client::keys::{Command, DialogKind, Hint};
use lithium_client::machine::{Machine, ProjectAt};
use lithium_client::models::Catalog;
use lithium_client::response::Response;
use lithium_client::response::agent::AgentResponse;
use lithium_client::response::project::ProjectResponse;
use lithium_client::settings::{self, Choice, Fit, General, OwnColors, Providers, SEARCH_ASKS};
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
    Notify(notify::Mode),
    StartupChecks,
    Manage(Manage),
    Configure(ConfigAction),
    Project(ProjectAt),
    Setup(ProjectAt),
    Environment(Edit),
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

impl Act {
    fn confirmation(self) -> Option<&'static str> {
        match self {
            Self::Remove(_) => Some("Remove"),
            Self::MakeHome { .. } => Some("Prefer"),
            Self::Manage(Manage::Install(_)) => Some("Install"),
            Self::Configure(ConfigAction::Delete(_)) => Some("Delete"),
            Self::Configure(configuration::STOP_SHARING) => Some("Stop sharing"),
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
            Act::Notify(_) | Act::Configure(_) | Act::Manage(_) | Act::MakeHome { .. } => "choose",
            Act::StartupChecks => "toggle",
            Act::Environment(_) | Act::Project(_) | Act::Setup(_) | Act::Home(_) => "open",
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
    pub machine: Option<String>,
    pub theme: theme::ThemeChoice,
    pub themes: Vec<theme::ThemeChoice>,
    pub notify: notify::Mode,
    pub preferences: Option<Box<Profile>>,
    pub presets: Vec<String>,
    /// The value in force of each shared preference.
    pub in_force: Values,
    pub startup_checks: bool,
    pub providers: Vec<Host>,
    pub writer: Option<Writer>,
    pub mode: RuntimeMode,
    pub agents_start_fast: bool,
    pub projects: Vec<ProjectHeld>,
}

/// The preferred checkout or an available alternative, with the others beside it.
pub struct ProjectHeld {
    /// As the list names it.
    pub name: String,
    /// None if no checkout can run new conversations.
    pub home: Option<(ProjectAt, Project)>,
    pub checkouts: Vec<CheckoutHeld>,
    /// An empty list means there is no choice to make.
    pub homes: Vec<HomeOffered>,
}

impl ProjectHeld {
    /// What [`Act::Home`] names it by.
    fn chosen_by(&self) -> Option<ProjectAt> {
        self.home.as_ref().map(|(at, _)| *at).or_else(|| self.homes.first().map(|offered| offered.at))
    }
}

/// A checkout that can be preferred.
pub struct HomeOffered {
    pub at: ProjectAt,
    pub machine: String,
    /// Its folder, and the project it keeps of its own there.
    pub said: String,
    /// Selected as the preferred checkout.
    pub is_home: bool,
    /// Why it cannot be chosen now.
    pub refused: Option<String>,
}

pub struct CheckoutHeld {
    pub at: ProjectAt,
    pub machine: String,
    pub folder: String,
}

type Mark = settings::Mark<Act>;
type Line = settings::Line<Act>;

/// The row typed in, and a blank row apart from what is listed.
const SEARCH_ROWS: usize = 2;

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
    /// What is typed while the sections show, which lists what it finds in their place.
    input: Input,
    typing: View,
    rows: View,
    notice: Text,
    keys: Text,
    pub named: KeysLine,
    pub updates: Updates,
    pub configuration: AgentSettings,
    environment: Option<Environment>,
    page: Option<Section>,
    /// The row marked while no page shows, the first row where none is.
    at: Option<Mark>,
    cursor: Option<Act>,
    /// The project whose preferred checkout is being chosen.
    homing: Option<ProjectAt>,
    asking: Option<Asking>,
    /// What the notice says while no question is asked, until the next key.
    said: Option<String>,
    marks: Vec<Mark>,
    /// Each row that cannot be chosen now, with why, as last drawn.
    refused: Vec<(Act, String)>,
    window: Window<usize>,
    room: Room,
    /// Whether the projects list had the keys as Settings opened, which it gives them back to.
    from_list: bool,
    /// The tickets the removals asked are answered under, with the name each project shows by.
    removals: Vec<(Ticket, String)>,
    provider_requests: Vec<(Ticket, Act)>,
    pending_project: Option<(PendingProject, Machine)>,
    group_defaults: bool,
    preference_request: Option<Ticket>,
    refreshed: HashMap<Machine, Result<(), String>>,
    preferences: Preferences,
}

impl Settings {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let input = Input::new(app).placeholder(SEARCH_ASKS).grow(1.0);
        let typing = View::new(app).row().padding_x(1).margin_edge(Edge::Bottom, 1).child(&input);
        let rows = View::new(app).column().overflow(Overflow::Hidden);
        let notice = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let body = View::new(app).column().child(&typing).child(&rows).child(&notice);
        let view = dialog::content(app, &title, None, &body, &keys);
        named.clicked_in(&keys);
        let window = Window::over(clicks, &view);
        Self {
            view,
            title,
            input,
            typing,
            rows,
            notice,
            keys,
            named,
            updates: Updates::default(),
            configuration: AgentSettings::default(),
            environment: None,
            page: None,
            at: None,
            cursor: None,
            homing: None,
            asking: None,
            said: None,
            marks: Vec::new(),
            refused: Vec::new(),
            window,
            room: room.clone(),
            from_list: false,
            removals: Vec::new(),
            provider_requests: Vec::new(),
            pending_project: None,
            group_defaults: false,
            preference_request: None,
            refreshed: Default::default(),
            preferences: Preferences::default(),
        }
    }

    pub fn open(&mut self, at: Section, from_list: bool) {
        self.from_list = from_list;
        self.refreshed.clear();
        self.pending_project = None;
        self.configuration = AgentSettings::default();
        self.environment = None;
        (self.page, self.at, self.cursor, self.asking, self.homing) = (None, Some(Mark::Section(at)), None, None, None);
        self.group_defaults = false;
        self.said = None;
        self.input.set_value("");
        self.window.to_first();
    }

    pub fn on_typed(&self, mut typed: impl FnMut(&mut Cx<'_>) + 'static) {
        self.input.on_change(move |cx, _| typed(cx));
    }

    /// What the search lists has changed, so its first row is marked.
    pub fn typed(&mut self) {
        self.at = None;
        self.window.to_first();
    }

    pub fn enter(&mut self, section: Section) -> Option<SettingsChoice> {
        self.at = Some(Mark::Section(section));
        if let Some(apart) = section.apart() {
            return Some(SettingsChoice::Show(apart));
        }
        (self.page, self.cursor, self.homing) = (Some(section), None, None);
        self.window.to_first();
        if section == Section::Configuration {
            return Some(SettingsChoice::Act(Act::Configure(ConfigAction::Open)));
        }
        if section == Section::Updates {
            self.cursor = self.updates.review().map(Act::Manage);
            if self.updates.refresh_on_entry() {
                return Some(SettingsChoice::Act(Act::Manage(Manage::Refresh)));
            }
        }
        None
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

    pub fn tell(&mut self, said: &str) {
        self.said = Some(said.to_owned());
    }

    pub fn key(&mut self, _: &App, key: &KeyEvent, back: bool) -> Option<SettingsChoice> {
        if key.kind == KeyEventKind::Release
            || key.kind == KeyEventKind::Repeat
                && (self.asking.is_some()
                    || self.page == Some(Section::Configuration) && key.matches("enter")
                    || self.environment.is_some() && (key.matches("enter") || key.matches("ctrl+s")))
        {
            return None;
        }
        self.said = None;
        self.pending_project = None;
        if let Some(editor) = &mut self.environment {
            if let Some(edit) = editor.key(key, back, self.cursor) {
                return Some(SettingsChoice::Act(Act::Environment(edit)));
            }
            if editor.typing() {
                if key.matches("up") || key.matches("down") {
                    self.window.scroll(if key.matches("up") { -1 } else { 1 });
                }
                return None;
            }
        }
        if self.configuration.input.is_some() {
            return self.configuration.typed(key, back);
        }
        if self.page == Some(Section::Configuration)
            && self.asking.is_none()
            && (back || key.matches("escape"))
            && let Some(action) = self
                .configuration
                .preview_back()
                .or_else(|| self.configuration.native_back())
                .or_else(|| self.configuration.conflict_back())
                .or_else(|| self.configuration.peer_back())
                .or_else(|| self.configuration.group_back())
        {
            self.cursor = Some(Act::Configure(action));
            self.window.to_first();
            return None;
        }
        if self.page == Some(Section::Configuration)
            && self.asking.is_none()
            && (back || key.matches("escape"))
            && self.configuration.selected()
        {
            self.cursor = Some(Act::Configure(ConfigAction::Select(self.configuration.machine())));
            self.window.to_first();
            return Some(SettingsChoice::Act(Act::Configure(ConfigAction::Open)));
        }
        if self.page == Some(Section::Configuration)
            && self.configuration.reading_status()
            && (key.matches("up") || key.matches("down"))
        {
            self.window.scroll(if key.matches("up") { -1 } else { 1 });
            return None;
        }
        if self.configuration.reading_preview() {
            if key.matches("up") || key.matches("down") {
                self.window.scroll(if key.matches("up") { -1 } else { 1 });
            }
            return None;
        }
        if let Some(asking) = &mut self.asking {
            let answer = asking.choice.key(key)?;
            let asking = self.asking.take()?;
            return (answer == 1).then_some(SettingsChoice::Act(asking.act));
        }
        let at = self.marks.iter().position(|mark| Some(*mark) == self.mark());
        let by = match () {
            () if back => return Some(SettingsChoice::Close),
            () if key.matches("escape") => {
                if let Some(project) = self.homing.take() {
                    self.cursor = Some(Act::Home(project));
                    return None;
                }
                return match self.page.take() {
                    // What the page alone chooses ends with it, so that a search reads each page as it opens.
                    Some(_) => {
                        (self.cursor, self.group_defaults) = (None, false);
                        None
                    }
                    // As T3 Code's settings search does, escape first clears what is typed.
                    None if !self.input.value().is_empty() => {
                        self.input.set_value("");
                        self.typed();
                        None
                    }
                    None => Some(SettingsChoice::Close),
                };
            }
            () if key.matches("enter") => {
                return match self.mark()? {
                    Mark::Section(section) => self.enter(section),
                    found @ Mark::Setting(section, _) => {
                        let chosen = self.enter(section);
                        self.at = Some(found);
                        chosen
                    }
                    Mark::Act(Act::Home(project)) => {
                        (self.homing, self.cursor) = (Some(project), None);
                        self.window.to_first();
                        None
                    }
                    Mark::Act(act) if let Some(label) = act.confirmation() => {
                        let refused = self.refused.iter().find(|(refused, _)| *refused == act);
                        match refused.map(|(_, why)| why.clone()) {
                            Some(why) => self.tell(&why),
                            None => {
                                match act {
                                    Act::Manage(Manage::Install(only)) => self.updates.select(only),
                                    Act::Configure(configuration::STOP_SHARING) => self.configuration.review_stop(),
                                    _ => {}
                                }
                                self.asking = Some(Asking { act, choice: Confirm::new("Cancel", label) });
                            }
                        }
                        None
                    }
                    Mark::Act(act) => {
                        if matches!(
                            act,
                            Act::Configure(
                                ConfigAction::Select(_)
                                    | ConfigAction::Group(_)
                                    | ConfigAction::Preview(_)
                                    | ConfigAction::Native(_)
                                    | ConfigAction::Conflict(_)
                            )
                        ) {
                            self.window.to_first();
                        }
                        Some(SettingsChoice::Act(act))
                    }
                };
            }
            () if key.matches("up") => -1,
            () if key.matches("down") => 1,
            () if self.page.is_none() => return Some(SettingsChoice::Typed),
            () => return None,
        };
        let to = at.map_or(0, |at| at.saturating_add_signed(by).min(self.marks.len().saturating_sub(1)));
        if let Some(mark) = self.marks.get(to).copied() {
            self.put(mark);
        }
        None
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

    /// `list` asks a removal's question, which goes unasked where it cannot be, as of a project since removed.
    pub fn draw(&mut self, app: &App, held: &SettingsValues, list: &List) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, None, &self.keys);
        self.input.in_theme(&theme);
        self.keep_keyboard(app);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        let asking = self.asking.as_ref().map(|asking| asking.act);
        let asked = asking.and_then(|act| match act {
            Act::Manage(action) => self.updates.question(action, &TerminalFit { app, inside }),
            Act::Remove(project) if list.has_listed(project.machine) => list.removal_asked(app, project, inside),
            Act::Configure(ConfigAction::Delete(item)) => self.configuration.deletion_question(app, item, inside),
            Act::Configure(configuration::STOP_SHARING) => self.configuration.stop_question(app, inside),
            Act::MakeHome { of, to } => list.home_asked(app, of, to, inside),
            _ => None,
        });
        if asking.is_some() && asked.is_none() {
            self.asking = None;
        }
        let standalone = asked.is_some() && matches!(asking, Some(Act::Configure(configuration::STOP_SHARING)));
        let warning = match self.page {
            Some(Section::Configuration) => self.said.as_ref().or(self.configuration.error.as_ref()),
            _ => self.said.as_ref(),
        };
        let notice = match asked {
            Some(mut rows) => {
                if !standalone {
                    rows.insert(0, String::new());
                }
                Some((rows, theme.foreground))
            }
            None => warning.map(|said| (wrapped(app, said, inside), theme.warning)),
        };
        let notice_rows = notice.as_ref().map_or(0, |(rows, _)| rows.len());
        match notice {
            Some((rows, color)) => self.notice.fg(color).set_text(rows.join("\n")).visible(true),
            None => self.notice.visible(false),
        };
        let homing =
            self.homing.and_then(|project| held.projects.iter().find(|held| held.chosen_by() == Some(project)));
        if homing.is_none_or(|held| held.homes.is_empty()) {
            self.homing = None;
        }
        let lines = if standalone { Vec::new() } else { self.lines(app, held, inside) };
        self.refused = held
            .projects
            .iter()
            .flat_map(|project| {
                let of = project.chosen_by();
                let refused = project.homes.iter().filter_map(move |offered| {
                    Some((Act::MakeHome { of: of?, to: offered.at }, offered.refused.clone()?))
                });
                refused.collect::<Vec<_>>()
            })
            .collect();
        self.marks = lines
            .iter()
            .filter_map(|line| match line {
                Line::Choice { mark, .. } => Some(*mark),
                _ => None,
            })
            .collect();
        // A preference change must keep the cursor on the same project.
        if let Some(Mark::Act(Act::Home(was))) = self.mark().filter(|mark| !self.marks.contains(mark)) {
            let of_it = held.projects.iter().find(|project| project.homes.iter().any(|offered| offered.at == was));
            if let Some(now) = of_it.and_then(ProjectHeld::chosen_by) {
                self.cursor = Some(Act::Home(now));
            }
        }
        if self.mark().is_none_or(|mark| !self.marks.contains(&mark)) {
            // A page the search opened is opened at the setting found, which only the page says the value of.
            let found = self.page.and(self.at).and_then(|found| settings::opens_at(found, &lines)).map(Mark::Act);
            let chosen = lines.iter().find_map(|line| match line {
                Line::Choice {
                    mark: mark @ Mark::Act(Act::Chose(Choice::Provider(..)) | Act::Configure(ConfigAction::Group(_))),
                    ..
                } => Some(*mark),
                Line::Choice { mark, chosen: true, .. } => Some(*mark),
                _ => None,
            });
            if let Some(mark) = found.or(chosen).or(self.marks.first().copied()) {
                self.put(mark);
            }
        }
        let homing =
            self.homing.and_then(|project| held.projects.iter().find(|held| held.chosen_by() == Some(project)));
        let title = match self.page {
            None => "Settings".to_owned(),
            Some(_) if let Some(editor) = &self.environment => editor.title(app, held),
            Some(_) if homing.is_some() => format!("Preferred machine for {}", homing.map_or("", |held| &held.name)),
            Some(Section::Configuration) => self.configuration.title(app),
            Some(section) => match &held.machine {
                Some(machine) if section.of_the_machine() => format!("{} on {machine}", section.name()),
                _ => section.name().to_owned(),
            },
        };
        self.title.set_text(cut_end(app, &title, inside));
        let mark = self.mark().filter(|_| !self.marks.is_empty());
        let enter = match mark {
            Some(Mark::Act(act)) => Some(Hint::own("enter", act.does())),
            Some(Mark::Section(_) | Mark::Setting(..)) => Some(Hint::own("enter", "open")),
            None => None,
        };
        let escape = match self.page {
            Some(_) => Hint::own("esc", "back"),
            None if !self.input.value().is_empty() => Hint::own("esc", "clear"),
            None => Hint::own("esc", "close"),
        };
        let hints = enter.into_iter().chain([escape, Hint::own("↑↓", "move")]);
        self.keys.set_text(match &self.asking {
            Some(asking) => asking.choice.draw(
                app,
                &self.named,
                usize::from(width),
                usize::from(height).saturating_sub(1 + notice_rows),
            ),
            None if let Some(editor) = &self.environment => {
                self.named.row(app, editor.hints(self.cursor), usize::from(width))
            }
            None if self.configuration.input.is_some() => self.named.row(
                app,
                vec![Hint::own("enter", "confirm"), Hint::own("esc", "cancel"), Hint::own("ctrl+u", "clear")],
                usize::from(width),
            ),
            None => self.named.row(app, hints.collect(), usize::from(width)),
        });
        let drawn: Vec<ChooserLine> = lines
            .into_iter()
            .map(|line| match line {
                Line::Heading(heading) | Line::Setting(heading) => ChooserLine::Heading(heading),
                Line::Said(said) => ChooserLine::Said(said),
                Line::Choice { mark: at, name, said, chosen } => {
                    ChooserLine::Choice { name, description: said, chosen, on_cursor: Some(at) == mark }
                }
            })
            .collect();
        let searching = if self.page.is_none() { SEARCH_ROWS } else { 0 };
        let room = usize::from(height).saturating_sub(1 + searching + self.named.rows() + notice_rows);
        draw_choices(app, &self.rows, &drawn, &self.window, room, inside, &theme);
    }

    /// What is typed goes to the search while the sections show, and the search shows only then.
    fn keep_keyboard(&self, app: &App) {
        let searches = self.page.is_none();
        self.typing.visible(searches);
        if searches && !self.input.is_focused() {
            self.input.focus();
        } else if !searches && self.input.is_focused() {
            app.blur();
        }
    }

    fn lines(&self, app: &App, held: &SettingsValues, inside: usize) -> Vec<Line> {
        let Some(page) = self.page else {
            return settings::search(&self.input.value(), |section| self.page_lines(app, held, inside, section));
        };
        if let Some(editor) = &self.environment {
            return editor.lines(app, held, inside, self.cursor);
        }
        self.page_lines(app, held, inside, page)
    }

    fn page_lines(&self, app: &App, held: &SettingsValues, inside: usize, page: Section) -> Vec<Line> {
        let choice = |act: Act, name: &str, said: String, chosen: bool| Line::Choice {
            mark: Mark::Act(act),
            name: name.to_owned(),
            said,
            chosen,
        };
        let mut lines = Vec::new();
        let fit = TerminalFit { app, inside };
        match page {
            Section::General => {
                let modes = notify::Mode::ALL.into_iter();
                let notifications = [Line::Setting("Thread notifications".to_owned())].into_iter().chain(
                    modes.map(|mode| choice(Act::Notify(mode), mode.label(), String::new(), held.notify == mode)),
                );
                let lane = format!("{LANE} columns. The default");
                let page = General {
                    theme: held.theme,
                    themes: &held.themes,
                    own_colors: OwnColors { label: "Terminal", said: "The terminal's own colors" },
                    lane: &lane,
                    notifications: notifications.collect(),
                    profile: held.preferences.as_deref(),
                    presets: &held.presets,
                    group_defaults: self.group_defaults,
                    in_force: held.in_force,
                };
                lines = settings::general(page, &fit);
            }
            Section::Configuration => {
                let can_run = held.providers.iter().any(|host| {
                    host.machine == self.configuration.machine() && !host.controller && host.accounts.is_some()
                });
                self.configuration.lines(app, &mut lines, inside, can_run);
            }
            Section::Updates => {
                let confirming_all =
                    matches!(self.asking.as_ref().map(|a| a.act), Some(Act::Manage(Manage::Install(None))));
                lines = self.updates.lines(&fit, true, confirming_all, (Act::StartupChecks, held.startup_checks));
            }
            Section::Providers => {
                let pending = |choice| self.provider_pending(Act::Chose(choice));
                let model_name = |agent: &str, model: &str| held.models.name(held.on, agent, model);
                let page = Providers {
                    hosts: &held.providers,
                    on: held.on,
                    writer: held.writer.as_ref(),
                    refreshed: &self.refreshed,
                    pending: &pending,
                    model_name: &model_name,
                };
                lines = settings::providers(&page, &fit);
            }
            Section::Threads => lines = settings::threads(held.mode, held.agents_start_fast),
            Section::Projects if self.homing.is_some() => {
                let chosen = held.projects.iter().find(|held| held.chosen_by() == self.homing);
                let Some((of, project)) = chosen.and_then(|project| Some((project.chosen_by()?, project))) else {
                    return lines;
                };
                lines.push(Line::Said("New threads start here when this machine is available.".to_owned()));
                lines.push(Line::Said("Other checkouts keep their own files, branches and threads.".to_owned()));
                lines.push(Line::Said(String::new()));
                lines.extend(project.homes.iter().map(|offered| {
                    let act = Act::MakeHome { of, to: offered.at };
                    choice(act, &offered.machine, offered.said.clone(), offered.is_home)
                }));
            }
            Section::Projects => {
                if held.projects.is_empty() {
                    lines.push(Line::Said("No projects yet.".to_owned()));
                }
                for project in &held.projects {
                    let ProjectHeld { name, home, checkouts, homes } = project;
                    lines.push(Line::Heading(name.clone()));
                    if let Some((at, project)) = home {
                        let starts_on = starts_on(app, held, at.machine, &project.defaults);
                        lines.push(choice(Act::Project(*at), "New threads", starts_on, false));
                        let setup =
                            project.setup().map_or_else(|| "None".to_owned(), |setup| one_line(app, &setup.command));
                        lines.push(choice(Act::Setup(*at), "Setup command", setup, false));
                    }
                    if let Some(at) = project.chosen_by().or_else(|| checkouts.first().map(|checkout| checkout.at)) {
                        lines.push(choice(
                            Act::Environment(Edit::Open(at)),
                            "Environment",
                            "Private files and secrets".into(),
                            false,
                        ));
                    }
                    if let Some(of) = project.chosen_by().filter(|_| !homes.is_empty()) {
                        let on: Vec<&str> =
                            homes.iter().filter(|offered| offered.is_home).map(|home| &*home.machine).collect();
                        let said = match on[..] {
                            [] => "Choose a checkout".to_owned(),
                            _ => on.join(", "),
                        };
                        lines.push(choice(Act::Home(of), "Preferred machine", said, false));
                    }
                    lines.extend(checkouts.iter().map(|CheckoutHeld { at, machine, folder }| {
                        let label = if home.as_ref().is_none_or(|(first, _)| first != at) {
                            format!("Checkout on {machine}")
                        } else if at.machine == Machine::HERE {
                            "Remove project here".to_owned()
                        } else {
                            format!("Remove checkout on {machine}")
                        };
                        choice(Act::Remove(*at), &label, folder.clone(), false)
                    }));
                }
            }
            // Sections shown in a view apart never open here.
            _ => {}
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
}

fn starts_on(app: &App, held: &SettingsValues, machine: Machine, defaults: &Defaults) -> String {
    let named = |model: &DefaultModel| one_line(app, &held.models.name(machine, &model.agent, &model.model));
    let model = defaults.model.as_ref().map(named);
    let said: Vec<String> = model.into_iter().chain(defaults.mode.map(|mode| mode_name(mode).to_owned())).collect();
    if said.is_empty() { "Not set".to_owned() } else { said.join(" · ") }
}

impl Dialog for Settings {
    fn has_input(&self) -> bool {
        self.configuration.input.is_some() || self.environment.as_ref().is_some_and(Environment::editing)
    }

    fn hidden(&mut self, _: &App, around: &mut dyn DialogSurroundings) {
        self.close_environment(around);
    }

    fn view(&self) -> &View {
        &self.view
    }

    fn keys(&self) -> (&'static str, Vec<Hint>) {
        ("Here, in Settings", self.named.all())
    }

    fn opened_by(&self) -> Option<Command> {
        Some(Command::Settings)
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
        let choice = Settings::key(self, app, key, back);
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
            && let Some(action) = act.preference(self.group_defaults, &group.presets)
        {
            if self.preference_request.is_none() {
                let ticket = around.daemons().preferences(None, action);
                around.hear(ticket);
                self.preference_request = Some(ticket);
            }
            return DialogOutcome::Took;
        }
        match choice {
            Some(SettingsChoice::Act(Act::Environment(edit))) => {
                self.edit_environment(edit, around);
                DialogOutcome::Took
            }
            Some(SettingsChoice::Act(Act::Chose(Choice::EditGroup(group)))) => {
                self.group_defaults = group;
                DialogOutcome::Took
            }
            Some(SettingsChoice::Act(
                act @ Act::Chose(Choice::Provider(machine, _) | Choice::RefreshProviders(machine)),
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

    fn paste(&mut self, _app: &App, text: &str) -> DialogOutcome {
        if let Some(editor) = &mut self.environment {
            editor.paste(text);
        } else if let Some(input) = &mut self.configuration.input {
            input.path.extend(text.chars().filter(|c| !c.is_control()));
        }
        DialogOutcome::Took
    }

    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        if self.asking.is_some() || self.environment.as_ref().is_some_and(Environment::typing) {
            return None;
        }
        let mark = self.window.pointed(row).and_then(|at| self.marks.get(at).copied())?;
        self.put(mark);
        Some(PointerAction::enter())
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        Settings::draw(self, app, &around.held(app), around.list());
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

    fn provider_action(&mut self, machine: Machine, act: Act, cx: &mut dyn DialogSurroundings) {
        let sent = match act {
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
        (self.homing, self.cursor) = (None, Some(Act::Home(of)));
        if let Err(why) = self.preferences.choose(to, around) {
            self.tell(why);
        }
    }
}

/// Settings opens over the page, and over the projects list where that has the keys, which it gives back on closing.
impl Feature for Settings {
    fn available(&self, _: &App, command: Command, model: &Model) -> bool {
        match command {
            Command::Defaults => matches!(model.listed(), Some(Listed::Projects(Some(_)))),
            _ => !model.starting(),
        }
    }

    /// The archive's keys name only what acts on what it shows.
    fn hint(&self, app: &App, command: Command, model: &Model) -> Option<&'static str> {
        let named = model.listed() != Some(Listed::Archive) && self.available(app, command, model);
        named.then(|| lithium_client::keys::entry_of(command).hint)
    }

    /// Asks for the models of what it names while it shows, as only those are named, and a provider may start its
    /// program to list them: the writer's agent on the page's machine, and each project's default agent. It draws
    /// from more than any one part, so the screen draws it again whenever anything moved.
    fn refresh(&mut self, _: &App, cx: &mut dyn Context) -> bool {
        if let Some(editor) = &mut self.environment
            && editor.lost_connection(cx)
        {
            self.tell("Connection lost. Reopen this checkout after reconnecting.");
        }
        let showing_updates = cx.model().has_keys() && self.page == Some(Section::Updates);
        self.updates.follow_group(&mut Releasing(cx), showing_updates);
        if !cx.model().has_keys() {
            return false;
        }
        if self.page == Some(Section::Configuration) {
            self.configuration.follow_group(cx);
            cx.daemons().connect(self.configuration.machine());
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
            let on = cx.model().on();
            if let Some(writer) = cx.model().offered(on).and_then(|offered| offered.writer) {
                cx.daemons().ask_models(on, writer.writer.agent);
            }
        } else if self.page == Some(Section::Projects) && self.environment.is_none() {
            let list = cx.daemons().thread_list().read();
            for (at, project) in &list.projects {
                if list.listed.contains(&at.machine)
                    && let Some(model) = &project.defaults.model
                {
                    cx.daemons().ask_models(at.machine, model.agent.clone());
                }
            }
        }
        false
    }

    fn run(&mut self, _: &App, command: Command, cx: &mut dyn Context) {
        let listed = cx.model().listed();
        match (command, listed) {
            (Command::Defaults, Some(Listed::Projects(Some(project)))) => {
                self.open(Section::Projects, true);
                self.enter(Section::Projects);
                self.choose(Act::Project(project));
                cx.cover(DialogKind::Settings);
                cx.queue(Ask::ChooseDefaults(project));
            }
            (Command::Settings, _) => {
                self.open(Section::General, listed.is_some());
                cx.cover(DialogKind::Settings);
            }
            (Command::Updates, _) => {
                let reviewing = self.updates.unseen() > 0;
                self.open(Section::Updates, listed.is_some());
                self.enter(Section::Updates);
                cx.cover(DialogKind::Settings);
                if !reviewing {
                    self.updates.look(&mut Releasing(cx));
                }
            }
            _ => {}
        }
    }

    fn heard(&mut self, app: &App, ticket: Ticket, machine: Machine, answer: Answer, cx: &mut dyn Context) {
        if let Some(editor) = &mut self.environment
            && editor.waiting_for(ticket)
        {
            self.said = editor.heard(app, answer);
            return;
        }
        if self.preference_request == Some(ticket) {
            self.preference_request = None;
            match answer {
                Answer::Response(Response::Machines(
                    lithium_client::response::machines::MachinesResponse::Preferences(_),
                )) => {}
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
        if self.configuration.heard(app, ticket, &answer, cx)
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

#[cfg(test)]
mod tests {
    use crate::testing::*;
    use lithium_client::machine::{Linked, Machine};
    use lithium_protocol::request::{self, ProjectChange};
    use lithium_protocol::{
        ClientMessage, Defaults, Project, ProjectAction, ProjectRepository, RuntimeMode, ThreadState, WorkspaceUpdate,
    };

    #[test]
    fn the_mode_for_new_threads_reaches_the_daemon_and_shows_as_the_daemon_holds_it() {
        let (app, sent) = listing(100, 30, threads());
        in_settings(&app, &["Threads", "Supervised"]);
        app.proxy().send(WorkspaceUpdate::NewThreads { mode: RuntimeMode::AutoAcceptEdits, agent: None }).unwrap();
        let told = settled(&app);

        let modes_sent: Vec<_> = sent
            .borrow()
            .iter()
            .filter(|sent| matches!(sent, ClientMessage::SetDefaultMode(request::SetDefaultMode { .. })))
            .cloned()
            .collect();
        assert_eq!(
            modes_sent,
            [ClientMessage::SetDefaultMode(request::SetDefaultMode { mode: RuntimeMode::ApprovalRequired })]
        );
        let chosen: Vec<_> = told.lines().filter(|line| line.contains('●')).collect();
        assert!(matches!(&chosen[..], [line, _] if line.contains("Auto-accept edits")), "{told}");
    }

    /// Opened at another setting's rows, Enter would change that one instead.
    #[test]
    fn a_setting_found_by_search_opens_at_its_own_rows() {
        let (app, sent) = listing(100, 30, threads());
        app.press("alt+,");
        app.type_text("fast mode");
        settled(&app);
        app.press("enter");
        app.press("down");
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
        in_settings(&app, &["Projects", "Remove project"]);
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

        in_settings(&app, &["Projects", "Remove checkout on mini"]);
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
        in_settings(&app, &["Projects", "Preferred machine", "mini"]);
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
