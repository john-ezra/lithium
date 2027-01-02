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
pub mod workflows;

pub use index::NONE_FOUND;
pub use kept::{Kept, StoredToolCalls, in_force, keeps_lane};
pub use pages::{
    Fit, General, Host, Providers, archive, archive_allows, archive_title, general, overview, providers, switcher,
    threads, unavailable,
};
pub use sign_ins::{Reveal, Revealed, SignIns};
pub use updates::{
    Manage, Releases, STARTUP_CHECK_AFTER, Scope, UPDATE_ACTIONS, UpdateReview, Updates, availability,
    package_versions, update_notice,
};

use crate::data::{Preference, PreferenceAction, RuntimeMode, ToolCalls};
use crate::keys::Command;
use crate::listing::By;
use crate::machine::{Machine, ThreadAt};
use crate::search::SettingsPage;
use crate::theme::ThemeChoice;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    Local,
    Remote,
    Group,
    Defaults,
    AllAccounts,
    Connection,
    Library,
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

/// Only the destinations in the sidebar. Search also reaches the pages within each.
pub const GROUPS: [(&str, &[Section]); 2] = [
    ("", &[Section::Local, Section::Remote, Section::Group, Section::Updates]),
    ("Workspace", &[Section::Projects, Section::ScheduledTasks, Section::Archive]),
];

const INTERFACE: &[Section] = &[Section::General, Section::Keybindings];
const AGENTS: &[Section] = &[Section::Providers, Section::Accounts, Section::Threads];
const SYSTEM: &[Section] = &[Section::Connection];
const MEMBERSHIP: &[Section] = &[Section::Environments];
const SHARED: &[Section] = &[Section::Defaults, Section::Library, Section::AllAccounts, Section::SourceControl];

/// A section that is a view of its own, which Settings shows in its place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Apart {
    Keys,
    Schedules,
    Linear,
    Machines,
}

/// What typing on the first page asks for, before anything is typed.
pub const SEARCH_ASKS: &str = "Search settings...";

impl Section {
    pub fn all() -> impl Iterator<Item = Section> {
        GROUPS
            .into_iter()
            .map(|(_, sections)| sections)
            .chain([INTERFACE, AGENTS, &[Self::Configuration], SYSTEM, MEMBERSHIP, SHARED])
            .flatten()
            .copied()
    }

    /// The destination to return to from a page. Only the pages common to both machines follow the picker.
    pub fn root(self, remote: Option<Machine>) -> Self {
        if INTERFACE.contains(&self) {
            Self::Local
        } else if AGENTS.contains(&self) || self == Self::Configuration || SYSTEM.contains(&self) {
            if remote.is_some() { Self::Remote } else { Self::Local }
        } else if MEMBERSHIP.contains(&self) || SHARED.contains(&self) {
            Self::Group
        } else {
            self
        }
    }

    pub fn is_configuration(self) -> bool {
        matches!(self, Self::Configuration | Self::Library)
    }

    pub fn is_accounts(self) -> bool {
        matches!(self, Self::Accounts | Self::AllAccounts)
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
            Section::Local => "This machine",
            Section::Remote => "Remote machines",
            Section::Group => "Group",
            Section::Defaults => "Interface defaults",
            Section::AllAccounts => "Account overview",
            Section::Library => "Skills library",
            Section::Connection => "Connection & startup",
            Section::General => "Interface",
            Section::Updates => "Updates",
            Section::Keybindings => "Keybindings",
            Section::Providers => "Providers",
            Section::Accounts => "Accounts",
            Section::Configuration => "Installed skills",
            Section::Threads => "Thread defaults",
            Section::ScheduledTasks => "Scheduled tasks",
            Section::Projects => "Projects",
            Section::SourceControl => "Linear",
            Section::Environments => "Members & access",
            Section::Archive => "Archive",
        }
    }

    pub fn holds(self) -> &'static str {
        match self {
            Section::Local => "Interface, agents and system settings",
            Section::Remote => "Choose a machine to configure",
            Section::Group => "Members and shared settings",
            Section::Defaults => "Preferences shared by the group",
            Section::AllAccounts => "Compare sign-ins across machines",
            Section::Connection => "Connections, paired phones and starting the server at login",
            Section::Library => "Share skills and instructions",
            Section::General => "Theme, alerts, tool calls, skills, thread width and sidebar",
            Section::Updates => "Installed versions, release channels and updates for all machines",
            Section::Keybindings => "Search commands and their shortcuts",
            Section::Configuration => "Skills and instructions on this machine",
            Section::Providers => "Launch options and text generation",
            Section::Accounts => "Sign in to Claude and Codex",
            Section::Threads => "Permissions, delegation and background activity",
            Section::ScheduledTasks => "Prompts that run on a schedule",
            Section::Projects => "Defaults, setup, workflows, private files, secrets and machines",
            Section::SourceControl => "Connect Linear for the group",
            Section::Environments => "Form, join or manage a group",
            Section::Archive => "Archived threads",
        }
    }

    /// What finds the section besides its name and what it holds.
    pub fn words(self) -> &'static [&'static str] {
        match self {
            Section::Local => &["local", "preferences", "proxy", "proxies"],
            Section::Remote => &["remote", "devices", "proxy", "proxies"],
            Section::Group => &["shared", "group settings"],
            Section::Defaults => &["group defaults", "shared preferences", "inherit"],
            Section::AllAccounts => &["group accounts", "account status"],
            Section::Library => &["group library", "distribution", "share", "skills and instructions"],
            Section::Connection => &[
                "start at login",
                "start server at login",
                "background server",
                "startup",
                "service",
                "availability",
                "connections",
                "network",
                "listen",
                "phone",
                "iphone",
                "pair a phone",
                "qr code",
            ],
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
                "thread grouping",
                "by status",
                "by project",
                "projects",
                "empty",
                "sidebar",
            ],
            Section::Updates => &[
                "check for updates",
                "check for updates on startup",
                "update all",
                "all machines",
                "group updates",
                "release channel",
                "update channel",
                "stable",
                "dev",
                "version",
            ],
            Section::Keybindings => &["keys", "keybindings", "shortcuts", "help"],
            Section::Configuration => &[
                "agent configuration",
                "skill manager",
                "import",
                "sync",
                "peer sharing",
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
                "background activity",
                "keep awake while agents work",
                "sleep",
            ],
            Section::ScheduledTasks => &["schedule", "scheduled", "tasks"],
            Section::Projects => &[
                "defaults",
                "project settings",
                "model",
                "new thread",
                "setup",
                "script",
                "worktree",
                "command",
                "workflows",
                "import",
                "export",
                "environment",
                "secrets",
                ".env",
                "clone",
                "add to another machine",
            ],
            Section::SourceControl => &["source control & issues", "issues", "tracker", "api key", "teams"],
            Section::Environments => &[
                "machines",
                "hub",
                "members",
                "access",
                "limited access",
                "full access",
                "work switches",
                "run threads",
                "take work",
                "add machine",
                "join group",
                "environments",
                "online",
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
            Section::Environments | Section::Connection => Some(Apart::Machines),
            _ => None,
        }
    }

    /// Only pages that can be read without starting a request are indexed down to the setting.
    pub fn read_before_opening(self) -> bool {
        matches!(self, Self::General | Self::Providers | Self::Threads | Self::Projects | Self::Defaults)
    }
}

/// A row of a page, or of the first page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line<A> {
    Heading(String),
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
    /// Options stay searchable when the dropdown is closed. Only opening it exposes them as individual stops.
    Select {
        name: String,
        options: Vec<(Mark<A>, String)>,
        in_force: Option<usize>,
        /// An action menu has no saved value.
        placeholder: &'static str,
        source: Option<String>,
    },
    /// A switch holds both marks so the cursor stays here after the daemon acknowledges the change.
    Switch {
        mark: Mark<A>,
        other: Mark<A>,
        name: String,
        on: bool,
        source: Option<String>,
    },
    /// An installed release and the action available for that machine.
    Release {
        machine: String,
        versions: String,
        status: String,
        action: Option<(Stop<A>, &'static str)>,
    },
}

impl<A> Line<A> {
    pub fn values(name: &str, options: Vec<(Mark<A>, String)>, in_force: Option<usize>) -> Self {
        Self::Select { name: name.to_owned(), options, in_force, placeholder: "Mixed", source: None }
    }

    pub fn selected(&self) -> Option<&str> {
        let Self::Select { options, in_force, placeholder, .. } = self else { return None };
        Some(in_force.and_then(|at| options.get(at)).map_or(placeholder, |(_, label)| label))
    }
}

/// A row takes one step to cross, however many choices its menu offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stop<A> {
    pub at: Mark<A>,
    others: Vec<Mark<A>>,
    select: bool,
}

impl<A: Copy + Eq> Stop<A> {
    pub fn holds(&self, mark: Mark<A>) -> bool {
        self.at == mark || self.others.contains(&mark)
    }
}

impl<A: Copy + Eq> Line<A> {
    pub fn stop(&self) -> Option<Stop<A>> {
        match self {
            Self::Choice { mark, .. } => Some(Stop { at: *mark, others: vec![], select: false }),
            Self::Release { action: Some((stop, _)), .. } => Some(stop.clone()),
            Self::Switch { mark, other, .. } => Some(Stop { at: *mark, others: vec![*other], select: false }),
            Self::Select { options, in_force, .. } => {
                let at = options.get(in_force.unwrap_or_default())?.0;
                Some(Stop { at, others: options.iter().map(|(m, _)| *m).filter(|m| *m != at).collect(), select: true })
            }
            _ => None,
        }
    }

    pub fn holds(&self, mark: Mark<A>) -> bool {
        match self {
            Self::Choice { mark: m, .. } => *m == mark,
            Self::Release { action: Some((stop, _)), .. } => stop.holds(mark),
            Self::Switch { mark: m, other, .. } => *m == mark || *other == mark,
            Self::Select { options, .. } => options.iter().any(|(m, _)| *m == mark),
            _ => false,
        }
    }

    pub fn stops(lines: &[Self]) -> Vec<Stop<A>> {
        lines.iter().filter_map(Self::stop).collect()
    }
}

pub fn first<A: Copy + Eq>(stops: &[Stop<A>]) -> Option<Mark<A>> {
    stops.first().map(|stop| stop.at)
}

pub fn landing<A: Copy + Eq>(stops: &[Stop<A>], at: Mark<A>) -> Option<Mark<A>> {
    stops.iter().find(|stop| stop.holds(at)).map(|stop| stop.at)
}

/// When the selected row leaves the page, stay near it even if another row arrived above it.
pub fn neighbor<A: Copy + Eq>(before: &[Stop<A>], after: &[Stop<A>], mark: Mark<A>) -> Option<Mark<A>> {
    let row = before.iter().position(|stop| stop.holds(mark))?;
    before[row + 1..].iter().chain(before[..row].iter().rev()).find_map(|stop| landing(after, stop.at))
}

/// Where Enter opens a dropdown, the mark to put on its current value.
pub fn dropdown<A: Copy + Eq>(stops: &[Stop<A>], at: Mark<A>) -> Option<Mark<A>> {
    stops.iter().find(|s| s.select && s.holds(at)).map(|s| s.at)
}

/// Replace a closed dropdown by its current value and choices. While open, only those choices take keys.
pub fn expand<A: Copy + Eq>(lines: &mut Vec<Line<A>>, at: Mark<A>) -> Option<Vec<Stop<A>>> {
    let i = lines.iter().position(|l| l.holds(at))?;
    let Line::Select { name, .. } = &lines[i] else { return None };
    let said = lines[i].selected()?.to_owned();
    let current = Line::Status { name: name.clone(), said };
    let Line::Select { options, in_force, .. } = std::mem::replace(&mut lines[i], current) else { unreachable!() };
    let end = i + 1 + options.len();
    lines.splice(
        i + 1..i + 1,
        options.into_iter().enumerate().map(|(n, (mark, name))| Line::Choice {
            mark,
            name,
            said: String::new(),
            chosen: in_force == Some(n),
        }),
    );
    Some(Line::stops(&lines[i + 1..end]))
}

pub fn stepped<A: Copy + Eq>(stops: &[Stop<A>], at: Option<Mark<A>>, down: isize) -> Option<Mark<A>> {
    let Some(row) = stops.iter().position(|s| at.is_some_and(|at| s.holds(at))) else { return first(stops) };
    let to = row.saturating_add_signed(down).min(stops.len() - 1);
    (to != row).then(|| stops[to].at)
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
    Archived(ThreadAt, Command),
    Theme(ThemeChoice),
    Open(Section),
    Remote(Machine),
    /// A search result that opens a page on a named remote.
    On(Machine, Section),
    /// The preset this machine follows, by its place among the group's presets, or none.
    FollowPreset(Option<usize>),
    /// This machine's override goes, so that it inherits the value.
    ResetPreference(Preference),
    ToolCalls(ToolCalls),
    LoadedSkills(bool),
    Readable(bool),
    ThreadsBy(By),
    EveryProject(bool),
    Mode(RuntimeMode),
    AgentsStartFast(bool),
    KeepAwake(bool),
    RemoveWorktreesOnArchive(bool),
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
    /// Resetting a value removes the reset action itself.
    pub fn leaves(self) -> bool {
        matches!(self, Choice::ResetPreference(_))
    }

    /// A group default and a machine override make different requests, even for the same value.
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

    /// What Enter does to the row.
    pub fn does(self) -> &'static str {
        match self {
            Choice::Theme(_)
            | Choice::FollowPreset(_)
            | Choice::ToolCalls(_)
            | Choice::Readable(_)
            | Choice::ThreadsBy(_)
            | Choice::EveryProject(_)
            | Choice::Mode(_) => "choose",
            Choice::AgentsStartFast(_)
            | Choice::KeepAwake(_)
            | Choice::RemoveWorktreesOnArchive(_)
            | Choice::LoadedSkills(_) => "toggle",
            Choice::Open(_) | Choice::On(..) | Choice::Remote(_) => "open",
            Choice::Archived(..) => "choose",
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
        if !heading.is_empty() {
            lines.push(Line::Heading(heading.to_owned()));
        }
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
pub fn search_on<A: Copy + Eq + From<Choice>>(
    typed: &str,
    hosts: &[Host],
    page: impl Fn(Section) -> Vec<Line<A>>,
) -> Vec<Line<A>> {
    let query = crate::data::fold_search_query(typed);
    if query.is_empty() {
        return sections();
    }
    let idle = hosts.iter().any(|host| host.machine == Machine::HERE && host.runs_no_work);
    let entries = Section::all().filter(|section| !idle || !AGENTS.contains(section)).flat_map(|section| {
        let lines = if section.read_before_opening() { page(section) } else { Vec::new() };
        [index::section(section)].into_iter().chain(index::settings(section, &lines))
    });
    let mut entries: Vec<_> = entries.collect();
    index::machines(hosts, &mut entries);
    let found = index::found(&query, &entries);
    if found.is_empty() { vec![Line::Said(NONE_FOUND.to_owned())] } else { found }
}

/// The row of `page` that a setting found by [`search_on`] opens it at: the value chosen, or else its first.
pub fn opens_at<A: Copy + Eq>(found: Mark<A>, page: &[Line<A>]) -> Option<A> {
    index::opens_at(found, page)
}
