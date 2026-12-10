use crate::accounts::provider_name;
use crate::chooser::{ChooserLine, draw_choices, mode_description, mode_name};
use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogKind, DialogOutcome, DialogSurroundings};
use crate::feature::{Answer, Ask, Context, Feature, Listed, Model, SaidIn};
use crate::fit::{cut_end, one_line, shown_reason};
use crate::frame::{LANE, Room};
use crate::keys::{Command, Hint};
use crate::keys_line::KeysLine;
use crate::list::{List, REMOVE_DROPPED, REMOVE_KEYS};
use crate::notify;
use crate::theme;
use crate::visibility::Visibility;
use crate::window::Window;
use lithium_client::daemons::Ticket;
use lithium_client::data::{Account, DefaultModel, Defaults, Project, RuntimeMode, Writer};
use lithium_client::machine::{Machine, ProjectAt};
use lithium_client::models::Catalog;
use lithium_client::response::Response;
use lithium_client::response::project::ProjectResponse;
use opentui::input::{KeyEvent, KeyEventKind};
use opentui::native::WrapMode;
use opentui::prelude::*;
use std::cell::Cell;
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    General,
    Keybindings,
    Providers,
    Threads,
    ScheduledTasks,
    Projects,
    SourceControl,
    Environments,
    Archive,
}

const GROUPS: [(Option<&str>, &[Section]); 5] = [
    (None, &[Section::General, Section::Keybindings]),
    (Some("Agents"), &[Section::Providers, Section::Threads, Section::ScheduledTasks]),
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
            Section::Keybindings => "Keybindings",
            Section::Providers => "Providers",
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
            Section::General => "Theme, alerts, tool calls, thread width, and project list",
            Section::Keybindings => "Every key",
            Section::Providers => "Accounts, and who writes titles and messages",
            Section::Threads => "Permissions for new threads",
            Section::ScheduledTasks => "Prompts that run on a schedule",
            Section::Projects => "Each project's defaults, setup, and checkouts",
            Section::SourceControl => "Linear",
            Section::Environments => "Machines linked with this one",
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
                "hide",
                "zen",
                "width",
                "readable",
                "line length",
                "projects",
                "empty",
                "sidebar",
            ],
            Section::Keybindings => &["keys", "keybindings", "shortcuts", "help"],
            Section::Providers => &[
                "accounts",
                "sign in",
                "api key",
                "variables",
                "writer",
                "titles",
                "commit messages",
                "text generation",
                "model",
            ],
            Section::Threads => &["permissions", "mode", "default", "new threads", "supervised", "full access"],
            Section::ScheduledTasks => &["schedule", "scheduled", "tasks", "workflows"],
            Section::Projects => {
                &["defaults", "project settings", "model", "new thread", "setup", "script", "worktree", "command"]
            }
            Section::SourceControl => &["linear", "issues", "tracker", "api key", "teams"],
            Section::Environments => &["machines", "connections", "pair", "link", "allow", "tailscale"],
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
            Section::General | Section::Providers | Section::Threads | Section::Projects => None,
        }
    }

    fn of_the_machine(self) -> bool {
        matches!(self, Section::Providers | Section::Threads | Section::ScheduledTasks | Section::SourceControl)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Theme(theme::ThemeChoice),
    Notify(notify::Mode),
    Visibility(Visibility),
    Readable(bool),
    EveryProject(bool),
    Accounts,
    Writer,
    Mode(RuntimeMode),
    Project(ProjectAt),
    Setup(ProjectAt),
    /// Chosen only once its question is answered.
    Remove(ProjectAt),
}

impl Act {
    fn does(self) -> &'static str {
        match self {
            Act::Theme(_)
            | Act::Notify(_)
            | Act::Visibility(_)
            | Act::Readable(_)
            | Act::EveryProject(_)
            | Act::Mode(_) => "choose",
            Act::Accounts | Act::Writer | Act::Project(_) | Act::Setup(_) => "open",
            Act::Remove(_) => "remove",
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
    pub readable: bool,
    pub every_project: bool,
    pub accounts: Vec<Account>,
    pub writer: Option<Writer>,
    pub mode: RuntimeMode,
    pub projects: Vec<ProjectHeld>,
}

/// A project as its settings show it: once, by its home, with its checkouts beside it.
pub struct ProjectHeld {
    /// As the list names it.
    pub name: String,
    /// `None` for checkouts with no project to be seen, which have nothing to set.
    pub home: Option<(ProjectAt, Project)>,
    pub checkouts: Vec<CheckoutHeld>,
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

struct Removing {
    project: ProjectAt,
    armed: Rc<Cell<bool>>,
}

pub struct Settings {
    pub view: View,
    title: Text,
    rows: View,
    notice: Text,
    keys: Text,
    pub named: KeysLine,
    page: Option<Section>,
    at: Section,
    cursor: Option<Act>,
    removing: Option<Removing>,
    marks: Vec<Mark>,
    window: Window<usize>,
    room: Room,
    /// Whether the projects list had the keys as Settings opened, which it gives them back to.
    from_list: bool,
    /// The tickets the removals asked are answered under, with the name each project shows by.
    removals: Vec<(Ticket, String)>,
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
            page: None,
            at: Section::General,
            cursor: None,
            removing: None,
            marks: Vec::new(),
            window,
            room: room.clone(),
            from_list: false,
            removals: Vec::new(),
        }
    }

    pub fn open(&mut self, at: Section, from_list: bool) {
        self.from_list = from_list;
        (self.page, self.at, self.cursor, self.removing) = (None, at, None, None);
        self.notice.visible(false);
        self.window.to_first();
    }

    pub fn enter(&mut self, section: Section) -> Option<SettingsChoice> {
        self.at = section;
        if let Some(apart) = section.apart() {
            return Some(SettingsChoice::Show(apart));
        }
        (self.page, self.cursor) = (Some(section), None);
        self.window.to_first();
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
            None => DialogOutcome::Took,
        }
    }

    pub fn tell(&mut self, said: &str) {
        self.notice.set_text(said).visible(true);
    }

    /// Only ctrl+y, which is never text, answers a removal's question, and any other key keeps the project.
    pub fn key(&mut self, app: &App, key: &KeyEvent, back: bool) -> Option<SettingsChoice> {
        if key.kind == KeyEventKind::Release || (self.removing.is_some() && key.kind == KeyEventKind::Repeat) {
            return None;
        }
        self.notice.visible(false);
        if let Some(removing) = self.removing.take() {
            if key.matches("ctrl+y") && !removing.armed.get() {
                self.tell("Kept: ctrl+y removes only once the question has shown for half a second.");
            }
            let confirmed = key.matches("ctrl+y") && removing.armed.get();
            return confirmed.then_some(SettingsChoice::Act(Act::Remove(removing.project)));
        }
        let at = self.marks.iter().position(|mark| Some(*mark) == self.mark());
        let by = match () {
            () if back => return Some(SettingsChoice::Close),
            () if key.matches("escape") => {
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
                    Mark::Act(Act::Remove(project)) => {
                        self.removing = Some(Removing { project, armed: dialog::armed_after(app) });
                        None
                    }
                    Mark::Act(act) => Some(SettingsChoice::Act(act)),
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
        let removing = self.removing.as_ref().map(|removing| removing.project);
        // A blank row sets the question apart from the rows above it.
        let asked = removing.and_then(|project| list.removal_asked(app, project, inside));
        let asked = asked.map(|asked| [String::new()].into_iter().chain(asked).collect::<Vec<_>>());
        if removing.is_some() && asked.is_none() {
            self.removing = None;
            self.notice.visible(false);
        }
        match &asked {
            Some(asked) => self.notice.fg(theme.foreground).set_text(asked.join("\n")).visible(true),
            None => self.notice.fg(theme.warning),
        };
        let notice_rows = match &asked {
            Some(asked) => asked.len(),
            None => usize::from(self.notice.is_visible()),
        };
        let lines = self.lines(app, held);
        self.marks = lines
            .iter()
            .filter_map(|line| match line {
                Line::Choice { mark, .. } => Some(*mark),
                _ => None,
            })
            .collect();
        if self.mark().is_none_or(|mark| !self.marks.contains(&mark)) {
            let chosen = lines.iter().find_map(|line| match line {
                Line::Choice { mark, chosen: true, .. } => Some(*mark),
                _ => None,
            });
            if let Some(mark) = chosen.or(self.marks.first().copied()) {
                self.put(mark);
            }
        }
        let title = match self.page {
            None => "Settings".to_owned(),
            Some(section) => match &held.machine {
                Some(machine) if section.of_the_machine() => format!("{} on {machine}", section.name()),
                _ => section.name().to_owned(),
            },
        };
        self.title.set_text(cut_end(app, &title, inside));
        let mark = self.mark();
        let enter = match mark {
            Some(Mark::Act(act)) => Some(Hint::own("enter", act.does())),
            Some(Mark::Section(_)) => Some(Hint::own("enter", "open")),
            None => None,
        };
        let escape = if self.page.is_some() { Hint::own("esc", "back") } else { Hint::own("esc", "close") };
        let hints = enter.into_iter().chain([escape, Hint::own("↑↓", "move"), Hint::own("ctrl+c", "quit")]);
        self.keys.set_text(match asked {
            Some(_) => self.named.asked(app, REMOVE_KEYS, usize::from(width)),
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

    fn lines(&self, app: &App, held: &SettingsValues) -> Vec<Line> {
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
            Some(Section::Providers) => {
                let accounts = held.accounts.iter().map(|account| one_line(app, &account.name)).collect::<Vec<_>>();
                let accounts = if accounts.is_empty() { "None yet".to_owned() } else { accounts.join(", ") };
                lines.push(choice(Act::Accounts, "Accounts", accounts, false));
                lines.push(choice(Act::Writer, "Text generation model", writes(app, held), false));
            }
            Some(Section::Threads) => {
                lines.push(Line::Heading("Permissions".to_owned()));
                lines.push(Line::Said("Default permissions for new threads. Projects can override them.".to_owned()));
                lines.extend(RuntimeMode::ALL.into_iter().map(|mode| {
                    choice(Act::Mode(mode), mode_name(mode), mode_description(mode).to_owned(), held.mode == mode)
                }));
            }
            Some(Section::Projects) => {
                if held.projects.is_empty() {
                    lines.push(Line::Said("No projects yet.".to_owned()));
                }
                for ProjectHeld { name, home, checkouts } in &held.projects {
                    lines.push(Line::Heading(name.clone()));
                    if let Some((at, project)) = home {
                        let starts_on = starts_on(app, held, at.machine, &project.defaults);
                        lines.push(choice(Act::Project(*at), "New threads", starts_on, false));
                        let setup =
                            project.setup().map_or_else(|| "None".to_owned(), |setup| one_line(app, &setup.command));
                        lines.push(choice(Act::Setup(*at), "Setup command", setup, false));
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

fn writes(app: &App, held: &SettingsValues) -> String {
    let Some(writer) = &held.writer else { return "Asking the daemon".to_owned() };
    let account = held.accounts.iter().find(|account| account.id == writer.agent);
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

    fn hide(&mut self) {
        self.view.visible(false);
    }

    fn key(&mut self, app: &App, key: &KeyEvent, back: bool, around: &mut dyn DialogSurroundings) -> DialogOutcome {
        match Settings::key(self, app, key, back) {
            Some(SettingsChoice::Act(Act::Remove(project))) => {
                let named = around.list().named(app, project);
                self.remove(project, named, around);
                DialogOutcome::Took
            }
            chosen => self.chose(chosen),
        }
    }

    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        let mark = self.window.pointed(row).and_then(|at| self.marks.get(at).copied())?;
        self.put(mark);
        Some(PointerAction::enter())
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        Settings::draw(self, app, &around.held(app), around.list());
    }

    fn feature(&self) -> Option<&dyn Feature> {
        Some(self)
    }

    fn feature_mut(&mut self) -> Option<&mut dyn Feature> {
        Some(self)
    }
}

impl Settings {
    fn remove(&mut self, project: ProjectAt, named: String, cx: &mut dyn Context) {
        match cx.remove_project(project) {
            Some(ticket) => self.removals.push((ticket, named)),
            None => self.tell("Not removed, as the daemon could not be reached."),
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
            _ => {}
        }
    }

    fn heard(&mut self, app: &App, ticket: Ticket, _: Machine, answer: Answer, cx: &mut dyn Context) {
        let Some(at) = self.removals.iter().position(|(asked, _)| *asked == ticket) else { return };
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
    use crate::conversation::ARM_AFTER;
    use crate::testing::*;
    use lithium_protocol::request;
    use lithium_protocol::{ClientMessage, RuntimeMode, WorkspaceUpdate};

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
        assert!(matches!(&chosen[..], [line] if line.contains("Auto-accept edits")), "{told}");
    }

    #[test]
    fn a_project_with_no_threads_is_removed_from_settings_only_by_ctrl_y_once_its_question_has_shown() {
        let (app, sent) = listing(100, 40, threads());
        let empty = project("/srv/empty");
        app.proxy().send(WorkspaceUpdate::ProjectListed { project: empty.clone() }).unwrap();
        settled(&app);
        in_settings(&app, &["Projects", "Remove project"]);
        let asked = settled(&app);
        app.press("ctrl+y");
        let sent_early = sent.borrow().clone();
        app.press("enter");
        app.advance(ARM_AFTER);
        app.press("ctrl+y");

        assert!(asked.contains("Remove project “empty”?"), "{asked}");
        assert!(sent_early.is_empty(), "removed before the question had shown for half a second");
        assert_eq!(*sent.borrow(), [ClientMessage::RemoveProject(request::RemoveProject { project: empty.id })]);
    }
}
