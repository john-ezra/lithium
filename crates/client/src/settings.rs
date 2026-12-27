//! Settings as every app shows it: which sections there are, in what order and under which headings, what each holds
//! and the words that find it; the settings of the pages every app draws alike and the choices of each; what typing on
//! the first page finds; and the preferences an app keeps on this machine, with how they meet the group's. An app draws
//! the rows, takes the keys, and does what a chosen row says.
//!
//! A page is rows of text, [`Line`], each choosable row marked by what choosing it does. That is the app's own type,
//! `A`, since each app has rows of its own beside the shared ones; a row the library makes is marked by a [`Choice`],
//! which the app's type is made from.

pub mod adding;
pub mod configuration;
pub mod environment;
mod index;
mod kept;
pub mod launch;
pub mod logins;
mod pages;
pub mod projects;
pub mod proxies;
mod sign_ins;
mod updates;

pub use index::NONE_FOUND;
pub use kept::{Kept, StoredToolCalls, in_force, keeps_lane};
pub use pages::{Fit, General, Host, OwnColors, Providers, general, providers, threads};
pub use sign_ins::{Reveal, Revealed, SignIns};
pub use updates::{
    Manage, Releases, STARTUP_CHECK_AFTER, Scope, UpdateReview, Updates, availability, found, package_versions,
};

use crate::data::{Preference, PreferenceAction, RuntimeMode, ToolCalls};
use crate::machine::Machine;
use crate::search::SettingsPage;
use crate::theme::ThemeChoice;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    General,
    Updates,
    Keybindings,
    Providers,
    Accounts,
    Configuration,
    Threads,
    ScheduledTasks,
    Projects,
    SourceControl,
    Environments,
    Archive,
}

/// The sections in order, each group under its heading, where it has one.
pub const GROUPS: [(&str, &[Section]); 4] = [
    ("Preferences", &[Section::General, Section::Keybindings]),
    (
        "Agents",
        &[Section::Providers, Section::Accounts, Section::Threads, Section::Configuration, Section::ScheduledTasks],
    ),
    ("Workspace", &[Section::Projects, Section::SourceControl, Section::Archive]),
    ("System", &[Section::Environments, Section::Updates]),
];

/// A section that is a view of its own, which Settings shows in its place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Apart {
    Keys,
    Schedules,
    Linear,
    Machines,
    Archived,
}

/// What typing on the first page asks for, before anything is typed.
pub const SEARCH_ASKS: &str = "Search settings...";

impl Section {
    pub fn all() -> impl Iterator<Item = Section> {
        GROUPS.into_iter().flat_map(|(_, sections)| sections.iter().copied())
    }

    /// Every page as search lists it, by its name and its words, numbered in the order of [`Section::all`].
    pub fn searched() -> Vec<SettingsPage> {
        Self::all().map(|section| SettingsPage { name: section.name(), words: section.words() }).collect()
    }

    /// The page search chose, by the number [`Section::searched`] gave it.
    pub fn searched_at(at: usize) -> Option<Section> {
        Self::all().nth(at)
    }

    pub fn name(self) -> &'static str {
        match self {
            Section::General => "Interface",
            Section::Updates => "Updates",
            Section::Keybindings => "Keybindings",
            Section::Providers => "Providers",
            Section::Accounts => "Accounts",
            Section::Configuration => "Skills & Instructions",
            Section::Threads => "Threads",
            Section::ScheduledTasks => "Scheduled tasks",
            Section::Projects => "Projects",
            Section::SourceControl => "Linear",
            Section::Environments => "Machines",
            Section::Archive => "Archive",
        }
    }

    pub fn holds(self) -> &'static str {
        match self {
            Section::General => "Theme, alerts, tool calls, skills, thread width, and project list",
            Section::Updates => "Lithium versions and release channels across your machines",
            Section::Keybindings => "Search commands and their shortcuts",
            Section::Configuration => "Library, distribution and status across machines",
            Section::Providers => "Providers by machine, launch options, proxies and text generation",
            Section::Accounts => "Sign in to Claude and Codex on your machines",
            Section::Threads => "Permissions and fast mode for subagents",
            Section::ScheduledTasks => "Prompts that run on a schedule",
            Section::Projects => "Defaults, setup, private files, secrets and machines",
            Section::SourceControl => "Connect Linear for the group",
            Section::Environments => "Form or join a group, add machines and manage connections",
            Section::Archive => "Archived threads",
        }
    }

    /// What finds the section besides its name and what it holds.
    pub fn words(self) -> &'static [&'static str] {
        match self {
            Section::General => &[
                "general",
                "theme",
                "presets",
                "shared preferences",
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
            Section::Updates => {
                &["check for updates", "check for updates on startup", "update channel", "stable", "dev", "version"]
            }
            Section::Keybindings => &["keys", "keybindings", "shortcuts", "help"],
            Section::Configuration => &[
                "agent configuration",
                "skill manager",
                "import",
                "sync",
                "peer updates",
                "harnesses",
                "AGENTS.md",
                "CLAUDE.md",
                "GEMINI.md",
            ],
            Section::Accounts => {
                &["connect", "reconnect", "sign in", "sign-in", "login", "add account", "claude", "codex"]
            }
            Section::Providers => &[
                "agent setup",
                "choose an agent",
                "refresh providers",
                "usage",
                "enable",
                "disable",
                "accounts",
                "email",
                "sign-in",
                "launch options",
                "cliproxyapi",
                "proxy",
                "management key",
                "pooled accounts",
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
            Section::Projects => &[
                "defaults",
                "project settings",
                "model",
                "new thread",
                "setup",
                "script",
                "worktree",
                "command",
                "environment",
                "secrets",
                ".env",
                "clone",
                "add to another machine",
            ],
            Section::SourceControl => &["source control & issues", "issues", "tracker", "api key", "teams"],
            Section::Environments => &[
                "environments",
                "start at login",
                "start server at login",
                "background server",
                "startup",
                "service",
                "availability",
                "online",
                "connections",
                "pair",
                "code",
                "tailnet",
                "link",
                "allow",
                "tailscale",
            ],
            Section::Archive => &["archived", "unarchive"],
        }
    }

    /// The view Settings shows in the section's place, where it is one.
    pub fn apart(self) -> Option<Apart> {
        match self {
            Section::Keybindings => Some(Apart::Keys),
            Section::ScheduledTasks => Some(Apart::Schedules),
            Section::SourceControl => Some(Apart::Linear),
            Section::Environments => Some(Apart::Machines),
            Section::Archive => Some(Apart::Archived),
            Section::General
            | Section::Configuration
            | Section::Updates
            | Section::Providers
            | Section::Accounts
            | Section::Threads
            | Section::Projects => None,
        }
    }

    /// Whether its page sets what one machine holds, so that its title names the machine.
    pub fn of_the_machine(self) -> bool {
        matches!(self, Section::Threads | Section::ScheduledTasks | Section::SourceControl)
    }

    /// Whether its page is drawn from what Settings holds before it opens, so that a search can read its rows. The
    /// others ask a machine for theirs as they open, or show apart, and are found by their names and words alone.
    pub fn read_before_opening(self) -> bool {
        match self {
            Section::General | Section::Providers | Section::Threads | Section::Projects => true,
            Section::Updates
            | Section::Accounts
            | Section::Keybindings
            | Section::Configuration
            | Section::ScheduledTasks
            | Section::SourceControl
            | Section::Environments
            | Section::Archive => false,
        }
    }
}

/// A row of a page, or of the first page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line<A> {
    Heading(String),
    /// A heading that names one setting, whose values are the choices under it.
    Setting {
        name: String,
        source: Option<String>,
    },
    Said(String),
    /// A name and value that line up with the choices, without taking a key.
    Status {
        name: String,
        said: String,
    },
    Choice {
        mark: Mark<A>,
        name: String,
        said: String,
        chosen: bool,
    },
    /// Buttons side by side that each act, the arrows moving the mark among them, and what is said beside them.
    Buttons {
        buttons: Vec<(Mark<A>, String)>,
        said: String,
    },
    /// The values of a setting as buttons side by side, after what the row is named, where it is. The row is one
    /// stop for the mark, and the arrows choose among its values, the one in force filled, if any is.
    Values {
        name: String,
        values: Vec<(Mark<A>, String)>,
        chosen: Option<usize>,
    },
    /// A chart that takes no key: what heads each column, then its rows.
    Chart {
        columns: Vec<String>,
        rows: Vec<ChartRow>,
    },
}

/// A row of a [`Line::Chart`]: a cell under each heading, or under the first ones alone where it has no more to
/// show, and what is said after them, where anything is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChartRow {
    pub cells: Vec<String>,
    pub said: String,
}

impl<A> Line<A> {
    pub fn blocks(lines: &[Self]) -> impl Iterator<Item = &[Self]> {
        lines.chunk_by(|_, next| !matches!(next, Self::Heading(_) | Self::Setting { .. }))
    }

    pub fn setting(name: &str) -> Self {
        Self::Setting { name: name.to_owned(), source: None }
    }
}

/// A row that takes a key, by what marks it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stop<A> {
    /// A choice, or buttons side by side that the arrows move the mark among.
    Marks(Vec<Mark<A>>),
    /// The values of a setting side by side, which the arrows choose among, and the one in force, if any is.
    Values(Vec<Mark<A>>, Option<usize>),
}

impl<A: Copy + Eq> Stop<A> {
    pub fn marks(&self) -> &[Mark<A>] {
        match self {
            Self::Marks(marks) | Self::Values(marks, _) => marks,
        }
    }

    pub fn holds(&self, mark: Mark<A>) -> bool {
        self.marks().contains(&mark)
    }
}

/// What an arrow does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step<A> {
    /// The mark goes there.
    To(Mark<A>),
    /// The value of the setting the mark is at is chosen, as Enter chooses a row.
    Choose(Mark<A>),
}

impl<A: Copy + Eq> Line<A> {
    /// How the row takes a key, where it takes one.
    pub fn stop(&self) -> Option<Stop<A>> {
        let marks = |buttons: &[(Mark<A>, String)]| buttons.iter().map(|(mark, _)| *mark).collect();
        match self {
            Self::Choice { mark, .. } => Some(Stop::Marks(vec![*mark])),
            Self::Buttons { buttons, .. } => Some(Stop::Marks(marks(buttons))),
            Self::Values { values, chosen, .. } => Some(Stop::Values(marks(values), *chosen)),
            Self::Heading(_) | Self::Setting { .. } | Self::Said(_) | Self::Status { .. } | Self::Chart { .. } => None,
        }
    }

    /// Whether the mark is at the row.
    pub fn holds(&self, mark: Mark<A>) -> bool {
        self.stop().is_some_and(|stop| stop.holds(mark))
    }

    /// Each row that takes a key, in order.
    pub fn stops(lines: &[Self]) -> Vec<Stop<A>> {
        lines.iter().filter_map(Self::stop).filter(|stop| !stop.marks().is_empty()).collect()
    }
}

/// The first mark of the rows that take a key.
pub fn first<A: Copy + Eq>(stops: &[Stop<A>]) -> Option<Mark<A>> {
    stops.first().and_then(|stop| stop.marks().first()).copied()
}

/// The values of a setting the mark is at, with the one in force, where it is at a row of them.
pub fn values<A: Copy + Eq>(stops: &[Stop<A>], at: Option<Mark<A>>) -> Option<(&[Mark<A>], Option<usize>)> {
    stops.iter().find_map(|stop| match stop {
        Stop::Values(marks, chosen) if at.is_some_and(|at| marks.contains(&at)) => Some((marks.as_slice(), *chosen)),
        _ => None,
    })
}

/// What the arrows do among [`Line::stops`]: the mark goes `down` rows on, to the first mark of that row, or `along`
/// in the row it is at, where that moves it among buttons, and chooses the next value where the row is a setting's.
/// The mark goes to the first of all where nothing of them is marked. `None` where the arrow changes nothing.
pub fn stepped<A: Copy + Eq>(stops: &[Stop<A>], at: Option<Mark<A>>, down: isize, along: isize) -> Option<Step<A>> {
    let found = stops.iter().enumerate().find_map(|(row, stop)| {
        let beside = stop.marks().iter().position(|mark| Some(*mark) == at)?;
        Some((row, beside))
    });
    let Some((row, beside)) = found else { return first(stops).map(Step::To) };
    let within = |marks: &[Mark<A>], from: usize| from.saturating_add_signed(along).min(marks.len() - 1);
    if along != 0 {
        return match &stops[row] {
            Stop::Marks(marks) => Some(within(marks, beside)).filter(|to| *to != beside).map(|to| Step::To(marks[to])),
            Stop::Values(marks, chosen) => {
                // With none in force, each arrow takes the value at its own end.
                let to = chosen.map_or(if along < 0 { 0 } else { marks.len() - 1 }, |chosen| within(marks, chosen));
                (Some(to) != *chosen).then(|| Step::Choose(marks[to]))
            }
        };
    }
    let to = row.saturating_add_signed(down).min(stops.len() - 1);
    (to != row).then(|| first(&stops[to..])).flatten().map(Step::To)
}

/// The arrows that move the mark from where it is among [`Line::stops`], as the keys line names them: left and right
/// too where it is at one of several buttons in a row.
pub fn arrows<A: Copy + Eq>(stops: &[Stop<A>], at: Option<Mark<A>>) -> &'static str {
    let beside =
        |stop: &Stop<A>| matches!(stop, Stop::Marks(marks) if marks.len() > 1) && at.is_some_and(|at| stop.holds(at));
    if stops.iter().any(beside) { "←→↑↓" } else { "↑↓" }
}

/// What a choosable row is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark<A> {
    Section(Section),
    /// A setting the search found: the first of its rows on the section's page.
    Setting(Section, A),
    Act(A),
}

/// What choosing a row of a page the library makes does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Theme(ThemeChoice),
    /// Whether the shared preferences below are the group's defaults, or this machine's.
    EditGroup(bool),
    /// The preset this machine follows, by its place among the group's presets, or none.
    FollowPreset(Option<usize>),
    /// This machine's override goes, so that it inherits the value.
    ResetPreference(Preference),
    ToolCalls(ToolCalls),
    LoadedSkills(bool),
    Readable(bool),
    EveryProject(bool),
    Mode(RuntimeMode),
    AgentsStartFast(bool),
    /// The machine's daemon is asked for its providers, which nothing has asked for yet.
    Connect(Machine),
    /// The provider of the machine's first accounts, by its place among them, is switched on or off.
    Provider(Machine, usize),
    ShowAccounts(Machine, Reveal),
    RefreshProviders(Machine),
    /// The launch options on this machine.
    Accounts(Machine),
    /// The machine's proxy connections.
    Proxies(Machine),
    Login(logins::Action),
    /// The model that writes titles and commit messages.
    Writer,
}

impl Choice {
    /// What the group is asked, where the choice is a shared preference and the group lists them: `group_defaults` as
    /// [`Choice::EditGroup`] last chose, with the group's presets by name.
    pub fn preference(self, group_defaults: bool, presets: &[String]) -> Option<PreferenceAction> {
        let (key, value) = match self {
            Choice::FollowPreset(index) => {
                let name = match index {
                    Some(at) => Some(presets.get(at)?.clone()),
                    None => None,
                };
                return Some(PreferenceAction::Follow { name });
            }
            Choice::ToolCalls(value) => (Preference::ToolCalls, Some(value.word())),
            Choice::LoadedSkills(show) => (Preference::LoadedSkills, Some(if show { "show" } else { "hide" })),
            Choice::Readable(lane) => (Preference::ThreadWidth, Some(if lane { "readable" } else { "full" })),
            Choice::EveryProject(all) => (Preference::Projects, Some(if all { "all" } else { "active" })),
            Choice::ResetPreference(key) => (key, None),
            _ => return None,
        };
        Some(match (group_defaults, value) {
            (true, Some(value)) => PreferenceAction::Group { key, value: value.into() },
            _ => PreferenceAction::Local { key, value: value.map(str::to_owned) },
        })
    }

    /// What Enter does to the row, for the keys line.
    pub fn does(self) -> &'static str {
        match self {
            Choice::Theme(_)
            | Choice::EditGroup(_)
            | Choice::FollowPreset(_)
            | Choice::ToolCalls(_)
            | Choice::LoadedSkills(_)
            | Choice::Readable(_)
            | Choice::EveryProject(_)
            | Choice::Mode(_)
            | Choice::AgentsStartFast(_) => "choose",
            Choice::ResetPreference(_) => "reset",
            Choice::Connect(_) => "connect",
            Choice::Provider(..) | Choice::ShowAccounts(..) => "toggle",
            Choice::RefreshProviders(_) => "refresh",
            Choice::Accounts(_) | Choice::Proxies(_) | Choice::Writer => "open",
            Choice::Login(action) => action.verb(),
        }
    }
}

/// The first page with nothing typed: the sections in their groups.
pub fn sections<A>() -> Vec<Line<A>> {
    let mut lines = Vec::new();
    for (heading, sections) in GROUPS {
        lines.push(Line::Heading(heading.to_owned()));
        lines.extend(sections.iter().map(|section| Line::Choice {
            mark: Mark::Section(*section),
            name: section.name().to_owned(),
            said: section.holds().to_owned(),
            chosen: false,
        }));
    }
    lines
}

/// What typing `typed` on the first page lists in place of the sections: the sections and the settings that match,
/// best first, each with where it is, or a row that says nothing matched. A setting is found on its page, which `page`
/// draws for each section [`Section::read_before_opening`]; the other sections are found by their names and words.
pub fn search<A: Copy + Eq>(typed: &str, page: impl Fn(Section) -> Vec<Line<A>>) -> Vec<Line<A>> {
    let query = crate::data::fold_search_query(typed);
    if query.is_empty() {
        return sections();
    }
    let entries = Section::all().flat_map(|section| {
        let lines = if section.read_before_opening() { page(section) } else { Vec::new() };
        [index::section(section)].into_iter().chain(index::settings(section, &lines))
    });
    let found = index::found(&query, &entries.collect::<Vec<_>>());
    if found.is_empty() { vec![Line::Said(NONE_FOUND.to_owned())] } else { found }
}

/// The row of `page` that a setting found by [`search`] opens it at: the value chosen, or else its first.
pub fn opens_at<A: Copy + Eq>(found: Mark<A>, page: &[Line<A>]) -> Option<A> {
    index::opens_at(found, page)
}
