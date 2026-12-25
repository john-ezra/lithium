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
pub mod logins;
mod pages;
pub mod projects;
mod sign_ins;
mod updates;

pub use index::NONE_FOUND;
pub use kept::{Kept, StoredToolCalls, in_force, keeps_lane};
pub use pages::{Fit, General, Host, OwnColors, Providers, general, providers, threads};
pub use sign_ins::{Reveal, SignIns};
pub use updates::{
    Manage, Releases, STARTUP_CHECK_AFTER, UpdateReview, Updates, availability, found, package_versions,
};

use crate::data::{Account, AccountChange, Preference, PreferenceAction, RuntimeMode, ToolCalls};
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
            Section::Providers => "Providers by machine, launch options and text generation",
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
                &["check for updates", "check group on startup", "update channel", "stable", "dev", "version"]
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
}

impl<A> Line<A> {
    pub fn blocks(lines: &[Self]) -> impl Iterator<Item = &[Self]> {
        lines.chunk_by(|_, next| !matches!(next, Self::Heading(_) | Self::Setting { .. }))
    }

    pub fn setting(name: &str) -> Self {
        Self::Setting { name: name.to_owned(), source: None }
    }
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
            Choice::Accounts(_) | Choice::Writer => "open",
            Choice::Login(action) => action.verb(),
        }
    }
}

/// What launch options ask to be typed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaunchAsk {
    NewAccount,
    /// The name of a new preset of the provider.
    NewName,
    Rename,
    Arguments,
}

impl LaunchAsk {
    pub fn change(self, target: String, typed: String) -> AccountChange {
        match self {
            Self::NewAccount => AccountChange::AddProfile { provider: target, name: typed },
            Self::NewName => AccountChange::Add { provider: target, name: typed },
            Self::Rename => AccountChange::Rename { account: target, name: typed },
            Self::Arguments => AccountChange::SetArguments { account: target, arguments: typed },
        }
    }

    pub fn question(self, of: &str) -> String {
        match self {
            LaunchAsk::NewAccount => format!("Name for a separate {of} login: "),
            LaunchAsk::NewName => format!("Name of the new {of} preset: "),
            LaunchAsk::Rename => format!("New name for {of}: "),
            LaunchAsk::Arguments => format!("Launch arguments for {of}: "),
        }
    }
}

pub fn add_account(account: &Account) -> Option<String> {
    (account.is_first() && matches!(account.provider.as_str(), "claude" | "codex"))
        .then(|| format!("Add {} account", crate::models::provider_name(&account.provider)))
}

pub fn launch_label(account: &Account) -> String {
    if account.isolated {
        format!("{} · Separate login", account.name)
    } else if !account.is_first() {
        format!("{} · Shares default login", account.name)
    } else {
        account.name.clone()
    }
}

pub fn removal_question(provider: &str, account: &str, isolated: bool) -> String {
    if isolated {
        return format!(
            "Remove {account} from {provider}? Its threads will be unavailable after restart. Its folder and sign-in stay on this machine."
        );
    }
    format!("Remove the {provider} preset {account}? Its threads will be unavailable after restart.")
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
