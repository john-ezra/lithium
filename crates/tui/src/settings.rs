use crate::accounts::provider_name;
use crate::chooser::{ChooserLine, draw_choices, mode_description, mode_name};
use crate::click::{Clicks, PointerAction, RowClick};
use crate::dialog;
use crate::dialogs::{Dialog, DialogOutcome, DialogSurroundings};
use crate::fit::{cut_end, one_line};
use crate::frame::Room;
use crate::keys::{Command, Hint};
use crate::keys_line::KeysLine;
use crate::machine::{Machine, ProjectAt};
use crate::models::Catalog;
use crate::notify;
use crate::theme;
use crate::visibility::Visibility;
use crate::window::Window;
use lithium_protocol::{Account, DefaultModel, Defaults, Project, RuntimeMode, Writer};
use opentui::input::{KeyEvent, KeyEventKind};
use opentui::native::WrapMode;
use opentui::prelude::*;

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
            Section::General => "Theme, alerts, tool calls, and project list",
            Section::Keybindings => "Every key",
            Section::Providers => "Accounts, and who writes titles and messages",
            Section::Threads => "Permissions for new threads",
            Section::ScheduledTasks => "Prompts that run on a schedule",
            Section::Projects => "Defaults and setup command of each project",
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
    EveryProject(bool),
    Accounts,
    Writer,
    Mode(RuntimeMode),
    Project(ProjectAt),
    Setup(ProjectAt),
}

impl Act {
    fn does(self) -> &'static str {
        match self {
            Act::Theme(_) | Act::Notify(_) | Act::Visibility(_) | Act::EveryProject(_) | Act::Mode(_) => "choose",
            Act::Accounts | Act::Writer | Act::Project(_) | Act::Setup(_) => "open",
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
    pub every_project: bool,
    pub accounts: Vec<Account>,
    pub writer: Option<Writer>,
    pub mode: RuntimeMode,
    /// Each with its name as the list shows it.
    pub projects: Vec<(ProjectAt, String, Project)>,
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
    marks: Vec<Mark>,
    window: Window<usize>,
    room: Room,
    /// Whether the projects list had the keys as Settings opened, which it gives them back to.
    from_list: bool,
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
            marks: Vec::new(),
            window,
            room: room.clone(),
            from_list: false,
        }
    }

    pub fn open(&mut self, at: Section, from_list: bool) {
        self.from_list = from_list;
        (self.page, self.at, self.cursor) = (None, at, None);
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
            None => DialogOutcome::Draw,
        }
    }

    pub fn tell(&mut self, said: &str) {
        self.notice.set_text(said).visible(true);
    }

    pub fn key(&mut self, key: &KeyEvent, back: bool) -> Option<SettingsChoice> {
        if key.kind == KeyEventKind::Release {
            return None;
        }
        self.notice.visible(false);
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

    pub fn draw(&mut self, app: &App, held: &SettingsValues) {
        let theme = app.theme();
        dialog::apply_theme(app, &self.title, None, &self.keys);
        self.notice.fg(theme.warning);
        let (width, height) = self.room.size();
        let inside = usize::from(width).saturating_sub(2);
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
        self.keys.set_text(self.named.row(app, hints.collect(), usize::from(width)));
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
        let room = usize::from(height).saturating_sub(1 + self.named.rows() + usize::from(self.notice.is_visible()));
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
                for (at, name, project) in &held.projects {
                    lines.push(Line::Heading(name.clone()));
                    let starts_on = starts_on(app, held, at.machine, &project.defaults);
                    lines.push(choice(Act::Project(*at), "New threads", starts_on, false));
                    let setup =
                        project.setup().map_or_else(|| "None".to_owned(), |setup| one_line(app, &setup.command));
                    lines.push(choice(Act::Setup(*at), "Setup command", setup, false));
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

    fn key(&mut self, _: &App, key: &KeyEvent, back: bool, _: &mut dyn DialogSurroundings) -> DialogOutcome {
        let chosen = Settings::key(self, key, back);
        self.chose(chosen)
    }

    fn point(&mut self, _: &App, row: RowClick) -> Option<PointerAction> {
        let mark = self.window.pointed(row).and_then(|at| self.marks.get(at).copied())?;
        self.put(mark);
        Some(PointerAction::enter())
    }

    fn draw(&mut self, app: &App, around: &dyn DialogSurroundings) {
        Settings::draw(self, app, &around.held(app));
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::*;
    use lithium_protocol::{ClientMessage, DaemonMessage, RuntimeMode};

    #[test]
    fn the_mode_for_new_threads_reaches_the_daemon_and_shows_as_the_daemon_holds_it() {
        let (app, sent) = listing(100, 30, threads());
        in_settings(&app, &["Threads", "Supervised"]);
        app.proxy().send(DaemonMessage::NewThreads { mode: RuntimeMode::AutoAcceptEdits, agent: None }).unwrap();
        let told = settled(&app);

        let modes_sent: Vec<_> =
            sent.borrow().iter().filter(|sent| matches!(sent, ClientMessage::SetDefaultMode { .. })).cloned().collect();
        assert_eq!(modes_sent, [ClientMessage::SetDefaultMode { mode: RuntimeMode::ApprovalRequired }]);
        let chosen: Vec<_> = told.lines().filter(|line| line.contains('●')).collect();
        assert!(matches!(&chosen[..], [line] if line.contains("Auto-accept edits")), "{told}");
    }
}
