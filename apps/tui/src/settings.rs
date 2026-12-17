mod configuration;
mod updates;
use configuration::{Action as ConfigAction, AgentSettings};

use crate::accounts::provider_name;
use crate::chooser::{ChooserLine, draw_choices, mode_description, mode_name};
use crate::click::{Clicks, PointerAction, RowClick};
use crate::confirm::Confirm;
use crate::dialog;
use crate::dialogs::{Dialog, DialogKind, DialogOutcome, DialogSurroundings};
use crate::feature::{Answer, Ask, Context, Feature, Listed, Model, SaidIn};
use crate::fit::{cut_end, one_line, shown_reason, wrapped};
use crate::frame::{LANE, Room};
use crate::home::Moves;
use crate::keys::{Command, Hint};
use crate::keys_line::KeysLine;
use crate::list::{List, REMOVE_DROPPED};
use crate::notify;
use crate::theme;
use crate::visibility::Visibility;
use crate::window::Window;
use lithium_client::daemons::Ticket;
use lithium_client::data::{
    Account, AccountChange, Availability, DefaultModel, Defaults, Member, Project, RuntimeMode, Writer,
};
use lithium_client::machine::{Machine, ProjectAt};
use lithium_client::models::Catalog;
use lithium_client::response::Response;
use lithium_client::response::agent::AgentResponse;
use lithium_client::response::project::ProjectResponse;
use opentui::input::{KeyEvent, KeyEventKind};
use opentui::native::WrapMode;
use opentui::prelude::*;
use std::collections::HashMap;
use updates::{Manage, Updates};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    General,
    Updates,
    Keybindings,
    Providers,
    Configuration,
    Threads,
    ScheduledTasks,
    Projects,
    SourceControl,
    Environments,
    Archive,
}

const GROUPS: [(Option<&str>, &[Section]); 5] = [
    (None, &[Section::General, Section::Updates, Section::Keybindings]),
    (Some("Agents"), &[Section::Providers, Section::Configuration, Section::Threads, Section::ScheduledTasks]),
    (Some("Code"), &[Section::Projects, Section::SourceControl]),
    (Some("Connections"), &[Section::Environments]),
    (None, &[Section::Archive]),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeparatePage {
    Keys,
    Schedules,
    Linear,
    Machines,
    Archived,
}

impl Section {
    pub fn all() -> impl Iterator<Item = Section> {
        GROUPS.into_iter().flat_map(|(_, sections)| sections.iter().copied())
    }

    pub fn name(self) -> &'static str {
        match self {
            Section::General => "General",
            Section::Updates => "Updates",
            Section::Keybindings => "Keybindings",
            Section::Providers => "Providers",
            Section::Configuration => "Agent configuration",
            Section::Threads => "Threads",
            Section::ScheduledTasks => "Scheduled tasks",
            Section::Projects => "Projects",
            Section::SourceControl => "Source control & issues",
            Section::Environments => "Environments",
            Section::Archive => "Archive",
        }
    }

    fn holds(self) -> &'static str {
        match self {
            Section::General => "Theme, alerts, tool calls, skills, thread width, and project list",
            Section::Updates => "Lithium versions and release channels across your machines",
            Section::Keybindings => "Every key",
            Section::Configuration => "Shared instructions and skills",
            Section::Providers => "Providers by machine, launch options and text generation",
            Section::Threads => "Permissions, and fast mode for subagents",
            Section::ScheduledTasks => "Prompts that run on a schedule",
            Section::Projects => "Each project's defaults, setup, and checkouts",
            Section::SourceControl => "Linear",
            Section::Environments => "Machines in your group and their availability",
            Section::Archive => "Archived threads",
        }
    }

    pub fn words(self) -> &'static [&'static str] {
        match self {
            Section::General => &[
                "theme",
                "colors",
                "appearance",
                "omarchy",
                "notifications",
                "notify",
                "sound",
                "bell",
                "desktop",
                "tool calls",
                "activity",
                "skills",
                "hide",
                "zen",
                "width",
                "readable",
                "line length",
                "projects",
                "empty",
                "sidebar",
            ],
            Section::Updates => &["update channel", "stable", "dev", "version"],
            Section::Keybindings => &["keys", "keybindings", "shortcuts", "help"],
            Section::Configuration => &["import", "instructions", "skills", "AGENTS.md", "CLAUDE.md", "GEMINI.md"],
            Section::Providers => &[
                "refresh providers",
                "usage",
                "enable",
                "disable",
                "accounts",
                "launch options",
                "writer",
                "titles",
                "commit messages",
                "text generation",
                "model",
            ],
            Section::Threads => &[
                "permissions",
                "mode",
                "default",
                "new threads",
                "supervised",
                "full access",
                "fast mode",
                "speed",
                "subagents",
                "limits",
            ],
            Section::ScheduledTasks => &["schedule", "scheduled", "tasks", "workflows"],
            Section::Projects => {
                &["defaults", "project settings", "model", "new thread", "setup", "script", "worktree", "command"]
            }
            Section::SourceControl => &["linear", "issues", "tracker", "api key", "teams"],
            Section::Environments => &[
                "machines",
                "start at login",
                "startup",
                "service",
                "availability",
                "online",
                "connections",
                "pair",
                "link",
                "allow",
                "tailscale",
            ],
            Section::Archive => &["archived", "unarchive"],
        }
    }

    fn apart(self) -> Option<SeparatePage> {
        match self {
            Section::Keybindings => Some(SeparatePage::Keys),
            Section::ScheduledTasks => Some(SeparatePage::Schedules),
            Section::SourceControl => Some(SeparatePage::Linear),
            Section::Environments => Some(SeparatePage::Machines),
            Section::Archive => Some(SeparatePage::Archived),
            Section::General
            | Section::Configuration
            | Section::Updates
            | Section::Providers
            | Section::Threads
            | Section::Projects => None,
        }
    }

    fn of_the_machine(self) -> bool {
        matches!(self, Section::Threads | Section::ScheduledTasks | Section::SourceControl)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Theme(theme::ThemeChoice),
    Notify(notify::Mode),
    Visibility(Visibility),
    LoadedSkills(bool),
    Manage(Manage),
    Configure(ConfigAction),
    Readable(bool),
    EveryProject(bool),
    Provider(Machine, usize),
    RefreshProviders(Machine),
    Accounts,
    Writer,
    Mode(RuntimeMode),
    AgentsStartFast(bool),
    Project(ProjectAt),
    Setup(ProjectAt),
    /// Shows where the home of the project could be: the project itself, or, of checkouts whose project no machine is
    /// seen to keep, the first of them.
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

impl Act {
    fn does(self) -> &'static str {
        match self {
            Act::Theme(_)
            | Act::Notify(_)
            | Act::Visibility(_)
            | Act::Configure(_)
            | Act::Manage(_)
            | Act::LoadedSkills(_)
            | Act::Readable(_)
            | Act::EveryProject(_)
            | Act::Mode(_)
            | Act::AgentsStartFast(_) => "choose",
            Act::Provider(..) => "toggle",
            Act::RefreshProviders(_) => "refresh",
            Act::Accounts | Act::Writer | Act::Project(_) | Act::Setup(_) | Act::Home(_) => "open",
            Act::Remove(_) => "remove",
            Act::MakeHome { .. } => "choose",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum SettingsChoice {
    Close,
    Show(SeparatePage),
    Act(Act),
}

pub struct SettingsValues {
    /// The machine whose daemon holds what is not a project's.
    pub on: Machine,
    pub models: Catalog,
    pub machine: Option<String>,
    pub theme: theme::ThemeChoice,
    pub themes: Vec<theme::ThemeChoice>,
    pub notify: notify::Mode,
    pub visibility: Visibility,
    pub loaded_skills: bool,
    pub readable: bool,
    pub every_project: bool,
    pub providers: Vec<ProviderHost>,
    pub writer: Option<Writer>,
    pub mode: RuntimeMode,
    pub agents_start_fast: bool,
    pub projects: Vec<ProjectHeld>,
    /// Some machine of the group is not reachable, or has not listed its projects, so one may keep a project unseen.
    pub unreached: bool,
}

fn availability(member: &Member) -> Result<Availability, &'static str> {
    if member.off {
        Err("Switched off here")
    } else if !member.can_be_dialed() {
        Err("No address. Check “Can be reached by” there.")
    } else {
        Ok(member.availability())
    }
}

pub struct ProviderHost {
    pub machine: Machine,
    pub name: String,
    pub controller: bool,
    pub accounts: Option<Vec<Account>>,
}

/// A project as its settings show it: once, by its home, with its checkouts beside it.
pub struct ProjectHeld {
    /// As the list names it.
    pub name: String,
    /// `None` for checkouts with no project to be seen, which have nothing to set.
    pub home: Option<(ProjectAt, Project)>,
    pub checkouts: Vec<CheckoutHeld>,
    /// Where its home could be, the machine that is its home among them. Empty where there is nothing to choose.
    pub homes: Vec<HomeOffered>,
}

impl ProjectHeld {
    /// What [`Act::Home`] names it by.
    fn chosen_by(&self) -> Option<ProjectAt> {
        self.home.as_ref().map(|(at, _)| *at).or_else(|| self.homes.first().map(|offered| offered.at))
    }
}

/// A machine that is sat at and holds the project's repository, which its home could be.
pub struct HomeOffered {
    pub at: ProjectAt,
    pub machine: String,
    /// Its folder, and the project it keeps of its own there.
    pub said: String,
    /// It is the home of the project the settings are of.
    pub is_home: bool,
    /// Why it cannot be chosen now.
    pub refused: Option<String>,
}

pub struct CheckoutHeld {
    pub at: ProjectAt,
    pub machine: String,
    pub folder: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mark {
    Section(Section),
    Act(Act),
}

enum Line {
    Heading(String),
    Said(String),
    Choice { mark: Mark, name: String, said: String, chosen: bool },
}

struct Asking {
    act: Act,
    choice: Confirm,
}

pub struct Settings {
    pub view: View,
    title: Text,
    rows: View,
    notice: Text,
    keys: Text,
    pub named: KeysLine,
    pub updates: Updates,
    pub configuration: AgentSettings,
    page: Option<Section>,
    at: Section,
    cursor: Option<Act>,
    /// The project whose home is being chosen, by what [`Act::Home`] names it, in place of the projects' rows.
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
    refreshed: HashMap<Machine, Result<(), String>>,
    moves: Moves,
}

impl Settings {
    pub fn new(app: &App, room: &Room, named: KeysLine, clicks: &Clicks) -> Self {
        let title = Text::new(app, "").wrap(WrapMode::None);
        let rows = View::new(app).column().overflow(Overflow::Hidden);
        let notice = Text::new(app, "").padding_x(1).wrap(WrapMode::None).visible(false);
        let keys = Text::new(app, "").wrap(WrapMode::None);
        let body = View::new(app).column().child(&rows).child(&notice);
        let view = dialog::content(app, &title, None, &body, &keys);
        named.clicked_in(&keys);
        let window = Window::over(clicks, &view);
        Self {
            view,
            title,
            rows,
            notice,
            keys,
            named,
            updates: Updates::default(),
            configuration: AgentSettings::default(),
            page: None,
            at: Section::General,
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
            refreshed: Default::default(),
            moves: Moves::default(),
        }
    }

    pub fn open(&mut self, at: Section, from_list: bool) {
        self.from_list = from_list;
        self.refreshed.clear();
        self.configuration = AgentSettings::default();
        (self.page, self.at, self.cursor, self.asking, self.homing) = (None, at, None, None, None);
        self.said = None;
        self.window.to_first();
    }

    pub fn enter(&mut self, section: Section) -> Option<SettingsChoice> {
        self.at = section;
        if let Some(apart) = section.apart() {
            return Some(SettingsChoice::Show(apart));
        }
        (self.page, self.cursor, self.homing) = (Some(section), None, None);
        self.window.to_first();
        if section == Section::Configuration {
            return Some(SettingsChoice::Act(Act::Configure(ConfigAction::Open)));
        }
        (section == Section::Updates && self.updates.refresh_on_entry())
            .then_some(SettingsChoice::Act(Act::Manage(Manage::Refresh)))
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
                && (self.asking.is_some() || self.page == Some(Section::Configuration) && key.matches("enter"))
        {
            return None;
        }
        self.said = None;
        if self.configuration.input.is_some() {
            return self.configuration.typed(key, back);
        }
        if self.asking.is_none()
            && (back || key.matches("escape"))
            && let Some(action) = self
                .configuration
                .preview_back()
                .or_else(|| self.configuration.native_back())
                .or_else(|| self.configuration.conflict_back())
                .or_else(|| self.configuration.peer_back())
        {
            self.cursor = Some(Act::Configure(action));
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
                    Some(_) => {
                        self.cursor = None;
                        None
                    }
                    None => Some(SettingsChoice::Close),
                };
            }
            () if key.matches("enter") => {
                return match self.mark()? {
                    Mark::Section(section) => self.enter(section),
                    Mark::Act(Act::Home(project)) => {
                        (self.homing, self.cursor) = (Some(project), None);
                        self.window.to_first();
                        None
                    }
                    Mark::Act(
                        act @ (Act::Remove(_)
                        | Act::Configure(ConfigAction::Delete(_))
                        | Act::MakeHome { .. }
                        | Act::Manage(Manage::Install(_))),
                    ) => {
                        let refused = self.refused.iter().find(|(refused, _)| *refused == act);
                        match refused.map(|(_, why)| why.clone()) {
                            Some(why) => self.tell(&why),
                            None => {
                                if let Act::Manage(Manage::Install(only)) = act {
                                    self.updates.select(only);
                                }
                                let label = match act {
                                    Act::Manage(_) => "Install",
                                    Act::MakeHome { .. } => "Make home",
                                    Act::Configure(_) => "Delete",
                                    _ => "Remove",
                                };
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
            None => Some(Mark::Section(self.at)),
            Some(_) => self.cursor.map(Mark::Act),
        }
    }

    fn put(&mut self, mark: Mark) {
        match mark {
            Mark::Section(section) => self.at = section,
            Mark::Act(act) => self.cursor = Some(act),
        }
    }

    /// `list` asks a removal's question, which goes unasked where it cannot be, as of a project since removed.
    pub fn draw(&mut self, app: &App, held: &SettingsValues, list: &List) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, None, &self.keys);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
        let asking = self.asking.as_ref().map(|asking| asking.act);
        let asked = asking.and_then(|act| match act {
            Act::Manage(action) => self.updates.question(app, action, inside),
            Act::Remove(project) => list.removal_asked(app, project, inside),
            Act::Configure(ConfigAction::Delete(item)) => self.configuration.deletion_question(app, item, inside),
            Act::MakeHome { of, to } => list.home_asked(app, of, to, inside, held.unreached),
            _ => None,
        });
        // A blank row sets the question apart from the rows above it.
        let asked = asked.map(|asked| [String::new()].into_iter().chain(asked).collect::<Vec<_>>());
        if asking.is_some() && asked.is_none() {
            self.asking = None;
        }
        let warning = match self.page {
            Some(Section::Configuration) => self.said.as_ref().or(self.configuration.error.as_ref()),
            _ => self.said.as_ref(),
        };
        let notice = match &asked {
            Some(asked) => Some((asked.clone(), theme.foreground)),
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
        let lines = self.lines(app, held, inside);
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
        // A home that moved names its project's row otherwise than before, which the cursor stays on.
        if let Some(Mark::Act(Act::Home(was))) = self.mark().filter(|mark| !self.marks.contains(mark)) {
            let of_it = held.projects.iter().find(|project| project.homes.iter().any(|offered| offered.at == was));
            if let Some(now) = of_it.and_then(ProjectHeld::chosen_by) {
                self.cursor = Some(Act::Home(now));
            }
        }
        if self.mark().is_none_or(|mark| !self.marks.contains(&mark)) {
            let chosen = lines.iter().find_map(|line| match line {
                Line::Choice { mark: mark @ Mark::Act(Act::Provider(..)), .. } => Some(*mark),
                Line::Choice { mark, chosen: true, .. } => Some(*mark),
                _ => None,
            });
            if let Some(mark) = chosen.or(self.marks.first().copied()) {
                self.put(mark);
            }
        }
        let homing =
            self.homing.and_then(|project| held.projects.iter().find(|held| held.chosen_by() == Some(project)));
        let title = match self.page {
            None => "Settings".to_owned(),
            Some(_) if homing.is_some() => format!("Home of {}", homing.map_or("", |held| &held.name)),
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
            Some(Mark::Section(_)) => Some(Hint::own("enter", "open")),
            None => None,
        };
        let escape = if self.page.is_some() { Hint::own("esc", "back") } else { Hint::own("esc", "close") };
        let hints = enter.into_iter().chain([escape, Hint::own("↑↓", "move")]);
        self.keys.set_text(match &self.asking {
            Some(asking) => asking.choice.draw(
                app,
                &self.named,
                usize::from(width),
                usize::from(height).saturating_sub(1 + notice_rows),
            ),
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
                Line::Heading(heading) => ChooserLine::Heading(heading),
                Line::Said(said) => ChooserLine::Said(said),
                Line::Choice { mark: at, name, said, chosen } => {
                    ChooserLine::Choice { name, description: said, chosen, on_cursor: Some(at) == mark }
                }
            })
            .collect();
        let room = usize::from(height).saturating_sub(1 + self.named.rows() + notice_rows);
        draw_choices(app, &self.rows, &drawn, &self.window, room, inside, &theme);
    }

    fn lines(&self, app: &App, held: &SettingsValues, inside: usize) -> Vec<Line> {
        let choice = |act: Act, name: &str, said: String, chosen: bool| Line::Choice {
            mark: Mark::Act(act),
            name: name.to_owned(),
            said,
            chosen,
        };
        let mut lines = Vec::new();
        match self.page {
            None => {
                for (at, (heading, sections)) in GROUPS.iter().enumerate() {
                    match heading {
                        Some(heading) => lines.push(Line::Heading((*heading).to_owned())),
                        None if at > 0 => lines.push(Line::Said(String::new())),
                        None => {}
                    }
                    lines.extend(sections.iter().map(|section| Line::Choice {
                        mark: Mark::Section(*section),
                        name: section.name().to_owned(),
                        said: section.holds().to_owned(),
                        chosen: false,
                    }));
                }
            }
            Some(Section::General) => {
                lines.push(Line::Heading("Theme".to_owned()));
                lines.extend(held.themes.iter().map(|look| {
                    let said = match look {
                        theme::ThemeChoice::Terminal => "The terminal's own colors",
                        theme::ThemeChoice::Omarchy => "Omarchy's current theme, as it switches",
                    };
                    choice(Act::Theme(*look), look.label(), said.to_owned(), held.theme == *look)
                }));
                lines.push(Line::Heading("Thread notifications".to_owned()));
                let modes = notify::Mode::ALL.into_iter();
                lines.extend(
                    modes.map(|mode| choice(Act::Notify(mode), mode.label(), String::new(), held.notify == mode)),
                );
                lines.push(Line::Heading("Tool calls in chat".to_owned()));
                lines.push(Line::Said("Hide the commands, edits, and searches agents run.".to_owned()));
                lines.push(Line::Said("Approvals, questions, and errors always show.".to_owned()));
                lines.extend(Visibility::ALL.into_iter().map(|shown| {
                    let said = match shown {
                        Visibility::ShowAll => "The default",
                        Visibility::HideSuccessful => "Keeps failures",
                        Visibility::HideAll => "",
                        Visibility::Zen => "Shows only final answers",
                    };
                    choice(Act::Visibility(shown), shown.label(), said.to_owned(), held.visibility == shown)
                }));
                lines.push(Line::Heading("Skills in thread details".to_owned()));
                lines.push(Line::Said("Lists skills the agent opened through tool calls.".to_owned()));
                let skills = [(true, "Show loaded skills", "The default"), (false, "Hide loaded skills", "")];
                lines.extend(skills.map(|(show, name, said)| {
                    choice(Act::LoadedSkills(show), name, said.to_owned(), held.loaded_skills == show)
                }));
                lines.push(Line::Heading("Thread width".to_owned()));
                let lane = format!("{LANE} columns. The default");
                let widths = [(true, "Readable line length", lane), (false, "Full width", "The whole pane".to_owned())];
                lines.extend(widths.map(|(readable, name, said)| {
                    choice(Act::Readable(readable), name, said, held.readable == readable)
                }));
                lines.push(Line::Heading("Projects in the list".to_owned()));
                let listings = [(false, "With active threads", "The default"), (true, "Every project", "")];
                lines.extend(listings.map(|(every, name, said)| {
                    choice(Act::EveryProject(every), name, said.to_owned(), held.every_project == every)
                }));
            }
            Some(Section::Configuration) => {
                let can_run = held.providers.iter().any(|host| {
                    host.machine == self.configuration.machine() && !host.controller && host.accounts.is_some()
                });
                self.configuration.lines(app, &mut lines, inside, can_run);
            }
            Some(Section::Updates) => {
                let confirming_all =
                    matches!(self.asking.as_ref().map(|a| a.act), Some(Act::Manage(Manage::Install(None))));
                self.updates.lines(app, &mut lines, inside, confirming_all);
            }
            Some(Section::Providers) => {
                for host in &held.providers {
                    lines.push(Line::Heading(host.name.clone()));
                    if host.controller {
                        lines.push(Line::Said("Controllers run no agents.".to_owned()));
                        continue;
                    }
                    let Some(accounts) = &host.accounts else {
                        lines.push(Line::Said("Machine unavailable".to_owned()));
                        continue;
                    };
                    for (index, account) in accounts.iter().filter(|account| account.is_first()).enumerate() {
                        let act = Act::Provider(host.machine, index);
                        let name = provider_name(&account.provider);
                        let said = if self.provider_pending(act) {
                            "Saving…".to_owned()
                        } else {
                            let state = if account.enabled { "On" } else { "Off" };
                            match account.missing_programs.is_empty() {
                                true => format!("{state} · Detected"),
                                false => {
                                    format!("{state} · Missing {}", one_line(app, &account.missing_programs.join(", ")))
                                }
                            }
                        };
                        lines.push(choice(act, name, said, account.enabled));
                    }
                    let refresh = Act::RefreshProviders(host.machine);
                    let result = self.refreshed.get(&host.machine);
                    let status = match result {
                        Some(Ok(())) => "Refreshed",
                        Some(Err(_)) => "Incomplete",
                        None if self.provider_pending(refresh) => "Refreshing…",
                        None => "Detection, models and usage",
                    };
                    lines.push(choice(refresh, "Refresh providers", status.to_owned(), false));
                    if let Some(Err(reason)) = result {
                        lines.extend(wrapped(app, reason, inside).into_iter().map(Line::Said));
                    }
                    if host.machine == held.on {
                        lines.push(choice(Act::Accounts, "Launch options", "Names and arguments".to_owned(), false));
                        lines.push(choice(Act::Writer, "Text generation model", writes(app, held, accounts), false));
                    }
                }
            }
            Some(Section::Threads) => {
                lines.push(Line::Heading("Permissions".to_owned()));
                lines.push(Line::Said("Default permissions for new threads. Projects can override them.".to_owned()));
                lines.extend(RuntimeMode::ALL.into_iter().map(|mode| {
                    choice(Act::Mode(mode), mode_name(mode), mode_description(mode).to_owned(), held.mode == mode)
                }));
                lines.push(Line::Heading("Fast mode for subagents".to_owned()));
                lines.push(Line::Said("Whether agents can start others in fast mode.".to_owned()));
                let speeds = [(false, "Off", "The default"), (true, "On", "Uses your limits sooner")];
                lines.extend(speeds.map(|(allowed, name, said)| {
                    choice(Act::AgentsStartFast(allowed), name, said.to_owned(), held.agents_start_fast == allowed)
                }));
            }
            Some(Section::Projects) if self.homing.is_some() => {
                let chosen = held.projects.iter().find(|held| held.chosen_by() == self.homing);
                let Some((of, project)) = chosen.and_then(|project| Some((project.chosen_by()?, project))) else {
                    return lines;
                };
                lines.push(Line::Said("The home keeps the project's name, defaults, and actions.".to_owned()));
                lines.push(Line::Said("Its new threads start there, and every other folder is a checkout.".to_owned()));
                lines.push(Line::Said(String::new()));
                lines.extend(project.homes.iter().map(|offered| {
                    let act = Act::MakeHome { of, to: offered.at };
                    choice(act, &offered.machine, offered.said.clone(), offered.is_home)
                }));
            }
            Some(Section::Projects) => {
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
                    if let Some(of) = project.chosen_by().filter(|_| !homes.is_empty()) {
                        let on: Vec<&str> =
                            homes.iter().filter(|offered| offered.is_home).map(|home| &*home.machine).collect();
                        let said = match on[..] {
                            [] => "No machine keeps it".to_owned(),
                            _ => on.join(", "),
                        };
                        lines.push(choice(Act::Home(of), "Home", said, false));
                    }
                    if let Some((at, _)) = home {
                        let removes = "Deletes its entry and its threads, not its files".to_owned();
                        lines.push(choice(Act::Remove(*at), "Remove project", removes, false));
                    }
                    lines.extend(checkouts.iter().map(|CheckoutHeld { at, machine, folder }| {
                        choice(Act::Remove(*at), &format!("Checkout on {machine}"), folder.clone(), false)
                    }));
                }
            }
            // Sections shown in a view apart never open here.
            Some(_) => {}
        }
        lines
    }
}

fn writes(app: &App, held: &SettingsValues, accounts: &[Account]) -> String {
    let Some(writer) = &held.writer else { return "Asking the daemon".to_owned() };
    let account = accounts.iter().find(|account| account.id == writer.agent);
    if account.is_some_and(|account| !account.active()) {
        return "Choose an enabled provider".to_owned();
    }
    let name = account.map_or_else(|| provider_name(&writer.agent).to_owned(), |account| one_line(app, &account.name));
    match &writer.model {
        Some(model) => format!("{name} · {}", one_line(app, &held.models.name(held.on, &writer.agent, model))),
        None => name,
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
        self.configuration.input.is_some()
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
        match Settings::key(self, app, key, back) {
            Some(SettingsChoice::Act(act @ (Act::Provider(machine, _) | Act::RefreshProviders(machine)))) => {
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
        if let Some(input) = &mut self.configuration.input {
            input.path.extend(text.chars().filter(|c| !c.is_control()));
        }
        DialogOutcome::Took
    }

    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        if self.asking.is_some() {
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
    fn provider_pending(&self, act: Act) -> bool {
        self.provider_requests.iter().any(|(_, pending)| *pending == act)
    }

    fn provider_action(&mut self, machine: Machine, act: Act, cx: &mut dyn DialogSurroundings) {
        let sent = match act {
            Act::Provider(_, index) => {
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
            Act::RefreshProviders(_) => cx.daemons().refresh_providers(machine),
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

    /// The question answered, the choice is made of the list as it now stands, and the projects show again.
    fn make_home(&mut self, of: ProjectAt, to: ProjectAt, around: &mut dyn DialogSurroundings) {
        let Some(plan) = around.list().home_plan(of, to) else { return };
        (self.homing, self.cursor) = (None, Some(Act::Home(of)));
        let machines = around.daemons().machines();
        if let Some(down) = plan.machines().find(|machine| !around.up(*machine)) {
            return self.tell(&format!("Not chosen: {} is not reachable.", machines.name(down)));
        }
        if let Some(said) = self.moves.begin(plan, &|machine| machines.name(machine), around) {
            self.tell(&said);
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
        named.then(|| crate::keys::entry_of(command).hint)
    }

    /// Asks for the models of what it names while it shows, as only those are named, and a provider may start its
    /// program to list them: the writer's agent on the page's machine, and each project's default agent. It draws
    /// from more than any one part, so the screen draws it again whenever anything moved.
    fn refresh(&mut self, _: &App, cx: &mut dyn Context) -> bool {
        if !cx.model().has_keys() {
            return false;
        }
        if self.page == Some(Section::Updates) {
            self.updates.follow_group(cx);
        } else if self.page == Some(Section::Configuration) {
            self.configuration.follow_group(cx);
        }
        let on = cx.model().on();
        let writer = cx.model().offered(on).and_then(|offered| Some(offered.writer?.writer.agent));
        let list = cx.daemons().thread_list().read();
        let defaults = list.projects.iter().filter_map(|(at, project)| {
            let agent = project.defaults.model.as_ref()?.agent.clone();
            Some((at.machine, agent))
        });
        let named: Vec<(Machine, String)> = writer.map(|agent| (on, agent)).into_iter().chain(defaults).collect();
        for (machine, agent) in named {
            cx.daemons().ask_models(machine, agent);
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
                self.open(Section::Updates, listed.is_some());
                self.enter(Section::Updates);
                cx.cover(DialogKind::Settings);
                self.updates.look(cx);
            }
            _ => {}
        }
    }

    fn heard(&mut self, app: &App, ticket: Ticket, machine: Machine, answer: Answer, cx: &mut dyn Context) {
        if let Some(at) = self.provider_requests.iter().position(|(asked, _)| *asked == ticket) {
            let (_, act) = self.provider_requests.remove(at);
            if let Act::RefreshProviders(_) = act {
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
        if self.configuration.heard(app, ticket, &answer) || self.updates.heard(ticket, &answer, cx) {
            return;
        }
        let Some(at) = self.removals.iter().position(|(asked, _)| *asked == ticket) else {
            let machines = cx.daemons().machines();
            let ended = self.moves.heard(app, ticket, answer, &|machine| machines.name(machine), cx);
            if let Some(said) = ended.flatten() {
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
    use lithium_protocol::request::{self, CarriedProject};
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

    /// A home moved with less than the project's whole record would look right and start its threads otherwise than
    /// its user set. And the folder moved from stops being the project only once the machine chosen has answered that
    /// it keeps the record, so that a choice that fails there changes nothing.
    #[test]
    fn a_home_chosen_takes_the_projects_whole_record_and_only_then_is_the_folder_left_made_a_checkout() {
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
        let choose_mini = || {
            for name in ["Home", "mini"] {
                mark(&app, name);
                app.press("enter");
            }
            let asked = settled(&app);
            app.press("right");
            app.press("enter");
            asked
        };
        let moves = || {
            let moves = |(_, sent): &&(Machine, ClientMessage)| {
                matches!(sent, ClientMessage::MakeProjectHome(_) | ClientMessage::MakeProjectCheckout(_))
            };
            sent.borrow().iter().filter(moves).cloned().collect::<Vec<_>>()
        };

        in_settings(&app, &["Projects"]);
        let asked = choose_mini();
        app.proxy().send(FromMachine { machine: mini, said: refusing("the disk is full") }).unwrap();
        let refused = (settled(&app), moves());
        choose_mini();
        let home = replying(|asked| matches!(asked, ClientMessage::MakeProjectHome(_)), Ok(()));
        app.proxy().send(FromMachine { machine: mini, said: home }).unwrap();
        settled(&app);

        let carried = CarriedProject { title: "Atlas".to_owned(), defaults, actions: vec![setup] };
        let made = request::MakeProjectHome { project: project_of(there), carried: Some(carried) };
        let made = (mini, ClientMessage::MakeProjectHome(made));
        assert!(asked.contains("Make mini the home of “Atlas”?") && asked.contains("atlas of its own"), "{asked}");
        assert!(refused.0.contains("nothing was changed"), "{}", refused.0);
        assert_eq!(refused.1, std::slice::from_ref(&made));
        let left = request::MakeProjectCheckout { project: project_of(here) };
        assert_eq!(moves(), [made.clone(), made, (Machine::HERE, ClientMessage::MakeProjectCheckout(left))]);
    }
}
