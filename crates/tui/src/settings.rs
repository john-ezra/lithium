//! Settings, which alt+s shows as a dialog, as T3 Code's one Settings page shows its sections: those Lithium has, in
//! T3 Code's order and groups, a group under its heading where T3 Code shows one and set apart by space alone where it
//! hides it. Enter opens the section chosen. General, Providers, Threads, and Projects show their choices in the
//! dialog itself; each other section is a view apart, which the screen shows in the dialog's place: the keys view, the
//! scheduled tasks, Linear's connection, the machines page, and the archived threads, which the list shows. Escape
//! steps back a level at a time: from a section to the sections, on the one it came from, and from there out of
//! Settings.
//!
//! The palette finds each section by its name and the words this table gives it, as T3 Code's palette finds each of
//! its settings.

use crate::accounts::provider_name;
use crate::chooser::{Drawn, draw_choices, mode_description, mode_name};
use crate::click::{Clicked, Clicks, Pointed};
use crate::dialog;
use crate::fit::{cut_end, one_line};
use crate::frame::Room;
use crate::keys::Hint;
use crate::keys_line::KeysLine;
use crate::machine::ProjectAt;
use crate::notify;
use crate::theme;
use crate::window::Window;
use lithium_protocol::{Account, Defaults, RuntimeMode, Writer};
use opentui::input::{KeyEvent, KeyEventKind};
use opentui::native::WrapMode;
use opentui::prelude::*;

/// A section of Settings, by T3 Code's name for it.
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

/// The sections in T3 Code's groups and order, each group with its heading where T3 Code shows one.
const GROUPS: [(Option<&str>, &[Section]); 5] = [
    (None, &[Section::General, Section::Keybindings]),
    (Some("Agents"), &[Section::Providers, Section::Threads, Section::ScheduledTasks]),
    (Some("Code"), &[Section::Projects, Section::SourceControl]),
    (Some("Connections"), &[Section::Environments]),
    (None, &[Section::Archive]),
];

/// A section that shows in a view apart from Settings' own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Apart {
    Keys,
    Schedules,
    Linear,
    Machines,
    Archived,
}

impl Section {
    /// Every section, in order.
    pub fn all() -> impl Iterator<Item = Section> {
        GROUPS.into_iter().flat_map(|(_, sections)| sections.iter().copied())
    }

    /// What T3 Code calls it.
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

    /// What it holds, which the sections say beside its name.
    fn holds(self) -> &'static str {
        match self {
            Section::General => "Theme and thread notifications",
            Section::Keybindings => "Every key",
            Section::Providers => "Accounts, and who writes titles and messages",
            Section::Threads => "Permissions for new threads",
            Section::ScheduledTasks => "Prompts that run on a schedule",
            Section::Projects => "What each project's new threads start on",
            Section::SourceControl => "Linear",
            Section::Environments => "Machines linked with this one",
            Section::Archive => "Archived threads",
        }
    }

    /// The other words the palette finds it by.
    pub fn words(self) -> &'static [&'static str] {
        match self {
            Section::General => {
                &["theme", "colors", "appearance", "omarchy", "notifications", "notify", "sound", "bell", "desktop"]
            }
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
            Section::Projects => &["defaults", "project settings", "model", "new thread"],
            Section::SourceControl => &["linear", "issues", "tracker", "api key", "teams"],
            Section::Environments => &["machines", "connections", "pair", "link", "allow", "tailscale"],
            Section::Archive => &["archived", "unarchive"],
        }
    }

    /// The view apart it shows in, where it is not one whose choices Settings shows itself.
    fn apart(self) -> Option<Apart> {
        match self {
            Section::Keybindings => Some(Apart::Keys),
            Section::ScheduledTasks => Some(Apart::Schedules),
            Section::SourceControl => Some(Apart::Linear),
            Section::Environments => Some(Apart::Machines),
            Section::Archive => Some(Apart::Archived),
            Section::General | Section::Providers | Section::Threads | Section::Projects => None,
        }
    }

    /// Whether what it holds is of the machine of the page shown, rather than of the interface or of every machine.
    fn of_the_machine(self) -> bool {
        matches!(self, Section::Providers | Section::Threads | Section::ScheduledTasks | Section::SourceControl)
    }
}

/// What a choice in a section does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// Draw the interface in the colors this follows.
    Theme(theme::Choice),
    /// Tell the user of each thread that comes to want them this way.
    Notify(notify::Mode),
    Accounts,
    Writer,
    /// Start new threads in this mode where their project names none.
    Mode(RuntimeMode),
    /// Show what the project's new threads start on.
    Project(ProjectAt),
}

impl Act {
    /// What enter does with it, in the keys line's word.
    fn does(self) -> &'static str {
        match self {
            Act::Theme(_) | Act::Notify(_) | Act::Mode(_) => "choose",
            Act::Accounts | Act::Writer | Act::Project(_) => "open",
        }
    }
}

/// What the user chose in Settings.
#[derive(Debug, PartialEq, Eq)]
pub enum Chosen {
    Close,
    Show(Apart),
    Act(Act),
}

/// What the settings hold now, which the sections' choices show.
pub struct Held {
    /// The name of the machine of the page shown, where the interface links to more than one.
    pub machine: Option<String>,
    /// The colors the interface follows, and those it offers.
    pub theme: theme::Choice,
    pub themes: Vec<theme::Choice>,
    pub notify: notify::Mode,
    pub accounts: Vec<Account>,
    /// Who writes, once the daemon has said.
    pub writer: Option<Writer>,
    /// The mode new threads start in where their project names none.
    pub mode: RuntimeMode,
    /// Every project of every machine, named, with its defaults.
    pub projects: Vec<(ProjectAt, String, Defaults)>,
}

/// Where the mark can be: on a section, among the sections, or on a choice of the section shown.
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
    /// What the keys line names, which the keys view lists whole.
    pub named: KeysLine,
    /// The section whose choices show, or none while the sections do.
    page: Option<Section>,
    /// The section chosen among the sections.
    at: Section,
    /// The choice chosen in the section shown, once there is one.
    cursor: Option<Act>,
    /// Where the mark can be, as last drawn, in order.
    marks: Vec<Mark>,
    window: Window<usize>,
    /// Where it draws.
    room: Room,
}

impl Settings {
    /// Settings, hidden.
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
        }
    }

    /// Shows the sections, with `at` chosen.
    pub fn open(&mut self, at: Section) {
        (self.page, self.at, self.cursor) = (None, at, None);
        self.notice.visible(false);
        self.window.to_first();
    }

    /// Opens `section`: its choices, which show here, or else the view apart it shows in, which the screen is to show.
    pub fn enter(&mut self, section: Section) -> Option<Chosen> {
        self.at = section;
        if let Some(apart) = section.apart() {
            return Some(Chosen::Show(apart));
        }
        (self.page, self.cursor) = (Some(section), None);
        self.window.to_first();
        None
    }

    /// Puts the mark on `act`, of the section shown.
    pub fn choose(&mut self, act: Act) {
        self.cursor = Some(act);
    }

    /// Shows Settings as they were left.
    pub fn show(&mut self) {
        self.view.visible(true);
    }

    pub fn hide(&mut self) {
        self.view.visible(false);
    }

    /// Says, under the choices, why one was not taken.
    pub fn tell(&mut self, said: &str) {
        self.notice.set_text(said).visible(true);
    }

    /// Acts on `key`, or on the key of the command that shows Settings if `back`, and says what the user chose by it,
    /// if anything.
    pub fn key(&mut self, key: &KeyEvent, back: bool) -> Option<Chosen> {
        if key.kind == KeyEventKind::Release {
            return None;
        }
        self.notice.visible(false);
        let at = self.marks.iter().position(|mark| Some(*mark) == self.mark());
        let by = match () {
            () if back => return Some(Chosen::Close),
            () if key.matches("escape") => {
                return match self.page.take() {
                    Some(_) => {
                        self.cursor = None;
                        None
                    }
                    None => Some(Chosen::Close),
                };
            }
            () if key.matches("enter") => {
                return match self.mark()? {
                    Mark::Section(section) => self.enter(section),
                    Mark::Act(act) => Some(Chosen::Act(act)),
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

    /// Puts the mark on `row`, if it is one of the choices drawn, as a click on it does, which then does what enter
    /// does there.
    pub fn point(&mut self, row: Clicked) -> Option<Pointed> {
        let mark = self.window.pointed(row).and_then(|at| self.marks.get(at).copied())?;
        self.put(mark);
        Some(Pointed::enter())
    }

    /// Where the mark is.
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

    /// Draws Settings as they stand, with what they hold now, `held`.
    pub fn draw(&mut self, app: &App, held: &Held) {
        let theme = app.theme();
        dialog::dress(app, &self.title, None, &self.keys);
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
        // A section opens on the choice in force, or else on its first.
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
        let drawn: Vec<Drawn> = lines
            .into_iter()
            .map(|line| match line {
                Line::Heading(heading) => Drawn::Heading(heading),
                Line::Said(said) => Drawn::Said(said),
                Line::Choice { mark: at, name, said, chosen } => {
                    Drawn::Choice { name, description: said, chosen, on_cursor: Some(at) == mark }
                }
            })
            .collect();
        let room = usize::from(height).saturating_sub(1 + self.named.rows() + usize::from(self.notice.is_visible()));
        draw_choices(app, &self.rows, &drawn, &self.window, room, inside, &theme);
    }

    /// The lines of what shows: the sections, or the choices of the section shown, as `held` has them.
    fn lines(&self, app: &App, held: &Held) -> Vec<Line> {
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
                        // Set apart by space alone, as T3 Code sets apart a group whose heading it hides.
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
                        theme::Choice::Terminal => "The terminal's own colors",
                        theme::Choice::Omarchy => "Omarchy's current theme, as it switches",
                    };
                    choice(Act::Theme(*look), look.label(), said.to_owned(), held.theme == *look)
                }));
                lines.push(Line::Heading("Thread notifications".to_owned()));
                let modes = notify::Mode::ALL.into_iter();
                lines.extend(
                    modes.map(|mode| choice(Act::Notify(mode), mode.label(), String::new(), held.notify == mode)),
                );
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
                lines.extend(held.projects.iter().map(|(project, name, defaults)| {
                    choice(Act::Project(*project), name, starts_on(app, defaults), false)
                }));
            }
            // Shown apart, and never here.
            Some(_) => {}
        }
        lines
    }
}

/// Who writes, as `held` has it: the account and the model it writes on.
fn writes(app: &App, held: &Held) -> String {
    let Some(writer) = &held.writer else { return "Asking the daemon".to_owned() };
    let account = held.accounts.iter().find(|account| account.id == writer.agent);
    let name = account.map_or_else(|| provider_name(&writer.agent).to_owned(), |account| one_line(app, &account.name));
    match &writer.model {
        Some(model) => format!("{name} · {}", one_line(app, &model.name)),
        None => name,
    }
}

/// What a project's new threads start on, as its own defaults say.
fn starts_on(app: &App, defaults: &Defaults) -> String {
    let model = defaults.model.as_ref().map(|model| one_line(app, &model.model.name));
    let said: Vec<String> = model.into_iter().chain(defaults.mode.map(|mode| mode_name(mode).to_owned())).collect();
    if said.is_empty() { "Not set".to_owned() } else { said.join(" · ") }
}

#[cfg(test)]
mod tests {
    use crate::testing::*;
    use lithium_protocol::{ClientMessage, DaemonMessage, RuntimeMode};

    /// The mode new threads start in, chosen in Settings · Threads, reaches the daemon as chosen, and the choice shown
    /// is the one the daemon says is in force, so that new threads never start in a mode other than the one shown.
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
