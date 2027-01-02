//! The projects page as every app shows it: each project of the group under its name, with what its new threads start
//! on, its setup command, the ways into its environment and its workflows, its preferred machine where there is a
//! choice, and each of its checkouts with the way to remove it; and the page that chooses the preferred machine. What
//! the projects are is read from the list as [`held`] gathers it; an app draws the rows and does what a chosen row
//! says.

use super::adding::{self, Offer};
use super::{Fit, Line, Mark};
use crate::chooser::mode_name;
use crate::data::{DefaultModel, Defaults, Project, ProjectAction};
use crate::group::{Group, GroupKey};
use crate::keys::Hint;
use crate::listing::FOLDER_MISSING;
use crate::local::folder_as_shown;
use crate::machine::{Machine, ProjectAt, Roster};

/// A project as the page shows it: the checkout preferred for new threads, or an available one, with the others beside
/// it.
pub struct ProjectHeld {
    /// As the list names it.
    pub name: String,
    /// None if no checkout can run new conversations.
    pub home: Option<(ProjectAt, Project)>,
    /// The checkout whose machine is asked for its workflows, a reachable one where there is one.
    pub workflows: Option<(ProjectAt, Sharing)>,
    pub checkouts: Vec<CheckoutHeld>,
    /// An empty list means there is no choice to make.
    pub homes: Vec<HomeOffered>,
    /// None where there is no machine to add it to.
    pub offer: Option<Offer>,
    /// The row back to the page adding it, while [`adding::Kept::follow`] says one is kept.
    pub adding: Option<(ProjectAt, String)>,
}

impl ProjectHeld {
    /// What [`ProjectRow::Home`] names it by.
    pub fn chosen_by(&self) -> Option<ProjectAt> {
        self.home.as_ref().map(|(at, _)| *at).or_else(|| self.homes.first().map(|offered| offered.at))
    }

    /// Even a project whose only checkout is on a machine that hosts no projects has an environment and can be removed.
    pub fn anchor(&self) -> Option<ProjectAt> {
        self.chosen_by().or_else(|| self.checkouts.first().map(|checkout| checkout.at))
    }

    pub fn summary(&self) -> String {
        match self.checkouts.as_slice() {
            [only] if only.at.machine == Machine::HERE => only.folder.clone(),
            [only] => format!("{} · {}", only.machine, only.folder),
            many => {
                let machines = many.iter().map(|checkout| checkout.machine.as_str()).collect::<Vec<_>>();
                format!("{} checkouts · {}", many.len(), machines.join(", "))
            }
        }
    }
}

/// Which machines keep a project's workflows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sharing {
    /// There is no other machine.
    Alone,
    /// The machine named, where an older daemon has not reported a shared identity.
    Only(String),
    Group,
}

/// A checkout that can be preferred.
pub struct HomeOffered {
    pub at: ProjectAt,
    pub machine: String,
    /// Its folder, and whether its machine is offline.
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
    /// The daemon distinguishes removing this checkout from removing the project.
    pub checkout: bool,
}

/// What choosing a row of the projects page does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectRow {
    /// Choose the model and mode new threads in the project start on.
    Defaults(ProjectAt),
    /// Set the command that runs in each new worktree.
    Setup(ProjectAt),
    /// Open the checkout's private files and secrets.
    Environment(ProjectAt),
    /// Open the project's workflows, which that checkout's machine is asked for.
    Workflows(ProjectAt),
    /// Choose the preferred checkout for new threads, on a page of its own.
    Home(ProjectAt),
    /// Add the project to another machine, on a page of its own.
    Add(ProjectAt),
    /// Chosen only once its question is answered.
    Remove(ProjectAt),
    /// As [`ProjectRow::Home`] names the project, with the folder on the machine chosen. Chosen only once its question
    /// is answered.
    MakeHome { of: ProjectAt, to: ProjectAt },
}

impl ProjectRow {
    /// What Enter does to the row.
    pub fn does(self) -> &'static str {
        match self {
            ProjectRow::Defaults(_)
            | ProjectRow::Setup(_)
            | ProjectRow::Environment(_)
            | ProjectRow::Workflows(_)
            | ProjectRow::Home(_)
            | ProjectRow::Add(_) => "open",
            ProjectRow::Remove(_) => "remove",
            ProjectRow::MakeHome { .. } => "choose",
        }
    }

    /// The word of the button that goes on, where the row asks first.
    pub fn confirmation(self) -> Option<&'static str> {
        match self {
            ProjectRow::Remove(_) => Some("Remove"),
            ProjectRow::MakeHome { .. } => Some("Prefer"),
            _ => None,
        }
    }
}

/// Every project of the group, from its `groups` as the list orders them: a project can briefly have two preferred
/// folders before registration settles, and they keep their settings together throughout. `home` is the user's home
/// folder, from which folders are named, and `up` says which machines are reachable.
pub fn held(
    groups: &[Group],
    roster: &Roster,
    home: Option<&str>,
    up: &dyn Fn(Machine) -> bool,
    fit: &dyn Fit,
) -> Vec<ProjectHeld> {
    groups
        .iter()
        .map(|group| {
            let preferred = group.homes().first().map(|(at, _)| *at);
            let places: Vec<_> = group.members().filter(|(at, _)| roster.hosts_projects(at.machine)).collect();
            let keeps = places.iter().find(|(at, _)| up(at.machine)).or(places.first());
            let workflows = keeps.map(|(at, _)| (*at, sharing(group, *at, roster, fit)));
            let home_held = places.first().map(|(at, project)| (*at, (*project).clone()));
            let checkouts = group
                .members()
                .map(|(at, project)| CheckoutHeld {
                    at,
                    machine: fit.one_line(&roster.name(at.machine)),
                    folder: fit.one_line(&folder_said(project, home)),
                    checkout: project.checkout,
                })
                .collect();
            let homes = homes_offered(group, preferred, roster, home, up, fit);
            let offer = adding::offer(group, roster, up, fit);
            ProjectHeld {
                name: fit.one_line(group.title()),
                home: home_held,
                workflows,
                checkouts,
                homes,
                offer,
                adding: None,
            }
        })
        .collect()
}

fn sharing(group: &Group, at: ProjectAt, roster: &Roster, fit: &dyn Fit) -> Sharing {
    match group.key {
        _ if roster.all().len() < 2 => Sharing::Alone,
        GroupKey::Repository(_) | GroupKey::Project(_) => Sharing::Group,
        GroupKey::Own(_) | GroupKey::NoProject => Sharing::Only(fit.one_line(&roster.name(at.machine))),
    }
}

fn homes_offered(
    group: &Group,
    preferred: Option<ProjectAt>,
    roster: &Roster,
    home: Option<&str>,
    up: &dyn Fn(Machine) -> bool,
    fit: &dyn Fit,
) -> Vec<HomeOffered> {
    if group.key == GroupKey::NoProject {
        return Vec::new();
    }
    let places: Vec<_> = group.members().filter(|(at, _)| roster.hosts_projects(at.machine)).collect();
    if places.len() < 2 && preferred.is_some() {
        return Vec::new();
    }
    places
        .into_iter()
        .map(|(at, kept)| {
            let machine = fit.one_line(&beginning(&roster.name(at.machine)));
            let folder = fit.one_line(&folder_said(kept, home));
            let is_home = Some(at) == preferred;
            let said = if up(at.machine) { folder } else { format!("{folder} · offline") };
            let refused = is_home.then(|| format!("{machine} is already preferred."));
            HomeOffered { at, machine, said, is_home, refused }
        })
        .collect()
}

/// A project's folder as the page names it, which says so where the folder is not there.
fn folder_said(project: &Project, home: Option<&str>) -> String {
    let folder = folder_as_shown(&project.folder, home);
    if project.missing { format!("{folder} · {FOLDER_MISSING}") } else { folder }
}

/// A machine's name where it begins a row or a sentence: only this machine's is in words of Lithium's own.
pub(super) fn beginning(name: &str) -> String {
    if name == "this machine" { crate::search::capitalized(name) } else { name.to_owned() }
}

fn row<A: From<ProjectRow>>(act: ProjectRow, name: &str, said: String, chosen: bool) -> Line<A> {
    Line::Choice { mark: Mark::Act(act.into()), name: name.to_owned(), said, chosen }
}

/// The projects page: each project under its name. `starts_on` says what its new threads start on, as [`starts_on`]
/// does with the machine's names for models.
pub fn projects<A: From<ProjectRow>>(
    held: &[ProjectHeld],
    starts_on: &dyn Fn(Machine, &Defaults) -> String,
    fit: &dyn Fit,
) -> Vec<Line<A>> {
    let mut lines = Vec::new();
    if held.is_empty() {
        lines.push(Line::Said("No projects yet.".to_owned()));
    }
    for project in held {
        lines.push(Line::Heading(project.name.clone()));
        lines.extend(project.settings(starts_on, fit));
        lines.extend(project.places());
    }
    lines
}

impl ProjectHeld {
    pub fn settings<A: From<ProjectRow>>(
        &self,
        starts_on: &dyn Fn(Machine, &Defaults) -> String,
        fit: &dyn Fit,
    ) -> Vec<Line<A>> {
        let mut lines = Vec::new();
        if let Some((at, project)) = &self.home {
            lines.push(row(ProjectRow::Defaults(*at), "New threads", starts_on(at.machine, &project.defaults), false));
            let setup = project.setup().map_or_else(|| "None".to_owned(), |setup| fit.one_line(&setup.command));
            lines.push(row(ProjectRow::Setup(*at), "Setup command", setup, false));
        }
        if let Some(at) = self.anchor() {
            lines.push(row(ProjectRow::Environment(at), "Environment", "Private files and secrets".into(), false));
        }
        if let Some((at, _)) = self.workflows {
            lines.push(row(ProjectRow::Workflows(at), "Workflows", "Read, import, export and remove".into(), false));
        }
        if let Some(of) = self.chosen_by().filter(|_| !self.homes.is_empty()) {
            let on: Vec<&str> =
                self.homes.iter().filter(|offered| offered.is_home).map(|home| &*home.machine).collect();
            let said = match on[..] {
                [] => "Choose a checkout".to_owned(),
                _ => on.join(", "),
            };
            lines.push(row(ProjectRow::Home(of), "Preferred machine", said, false));
        }
        lines
    }

    /// Where it is: the way to add it to another machine, and to remove each checkout.
    pub fn places<A: From<ProjectRow>>(&self) -> impl Iterator<Item = Line<A>> {
        let offered = self.offer.as_ref().map(|offer| {
            let machines: Vec<_> = offer.targets.iter().map(|target| beginning(&target.name)).collect();
            (offer.from, machines.join(", "))
        });
        let add = self.adding.clone().or(offered);
        let add = add.map(|(from, said)| row(ProjectRow::Add(from), "Add to another machine", said, false));
        add.into_iter().chain(self.checkouts.iter().map(|CheckoutHeld { at, machine, folder, checkout }| {
            let label = match (*checkout, at.machine) {
                (true, _) => format!("Remove checkout on {machine}"),
                (false, Machine::HERE) => "Remove project here".to_owned(),
                (false, _) => format!("Remove project on {machine}"),
            };
            row(ProjectRow::Remove(*at), &label, folder.clone(), false)
        }))
    }
}

/// The checkout whose defaults [`ProjectRow::Defaults`] of `at` sets: `at` where its machine is up, and else a checkout
/// of its `group` on a machine that hosts projects and is up, where there is one.
pub fn available(group: Option<&Group>, roster: &Roster, at: ProjectAt, up: &dyn Fn(Machine) -> bool) -> ProjectAt {
    if up(at.machine) {
        return at;
    }
    let Some(group) = group else { return at };
    group
        .members()
        .find(|(other, _)| roster.hosts_projects(other.machine) && up(other.machine))
        .map_or(at, |(other, _)| other)
}

/// The project whose preferred checkout [`ProjectRow::Home`] chooses, by what it names it by.
pub fn homing(held: &[ProjectHeld], of: ProjectAt) -> Option<&ProjectHeld> {
    held.iter().find(|held| held.chosen_by() == Some(of)).filter(|held| !held.homes.is_empty())
}

/// The page that chooses the preferred checkout of `project`, as [`homing`] finds it.
pub fn homes<A: From<ProjectRow>>(project: &ProjectHeld) -> Vec<Line<A>> {
    let Some(of) = project.chosen_by() else { return Vec::new() };
    let mut lines = vec![
        Line::Said("New threads start here when this machine is available.".to_owned()),
        Line::Said("Other checkouts keep their own files, branches and threads.".to_owned()),
        Line::Said(String::new()),
    ];
    lines.extend(project.homes.iter().map(|offered| {
        row(ProjectRow::MakeHome { of, to: offered.at }, &offered.machine, offered.said.clone(), offered.is_home)
    }));
    lines
}

/// The title of the page [`homes`] draws.
pub fn homes_title(project: &ProjectHeld) -> String {
    format!("Preferred machine for {}", project.name)
}

/// Each checkout that cannot be preferred now, with why.
pub fn refused(held: &[ProjectHeld]) -> Vec<(ProjectRow, String)> {
    held.iter()
        .flat_map(|project| {
            let of = project.chosen_by();
            project.homes.iter().filter_map(move |offered| {
                Some((ProjectRow::MakeHome { of: of?, to: offered.at }, offered.refused.clone()?))
            })
        })
        .collect()
}

/// Asked before the checkout on `machine` becomes the preferred one of the project `title` names.
pub fn prefer_question(machine: &str, title: &str) -> String {
    format!("Prefer {machine} for new threads in “{title}”? Existing threads stay where they are.")
}

/// What new threads of a project start on: its model, by the name `named` gives it, and its mode, or that it names
/// neither.
pub fn starts_on(defaults: &Defaults, named: impl Fn(&DefaultModel) -> String) -> String {
    let model = defaults.model.as_ref().map(named);
    let said: Vec<String> = model.into_iter().chain(defaults.mode.map(|mode| mode_name(mode).to_owned())).collect();
    if said.is_empty() { "Not set".to_owned() } else { said.join(" · ") }
}

/// What the setup command is, under its page's title.
pub const SETUP_SAID: &str = "Runs in each new worktree made for a thread of this project, and in the project when it \
                              is added to another machine, with LITHIUM_PROJECT_ROOT and LITHIUM_WORKTREE_PATH set. \
                              Leave it empty to run nothing.";

/// The setting beside the command.
pub const SETUP_WAITS: &str = "Wait for it to finish before the agent starts";

/// What the command's field shows while it is empty.
pub const SETUP_PLACEHOLDER: &str = "npm ci";

/// The keys of the setup command's page, while the command has them.
pub const SETUP_COMMAND_KEYS: &[Hint] =
    &[Hint::control("enter", "save"), Hint::own("↑↓", "field"), Hint::control("esc", "cancel")];

/// The keys of the setup command's page, while the setting beside it has them.
pub const SETUP_WAITS_KEYS: &[Hint] = &[
    Hint::control("enter", "save"),
    Hint::own("space", "on or off"),
    Hint::own("↑↓", "field"),
    Hint::control("esc", "cancel"),
];

/// The title of the setup command's page, of the project named.
pub fn setup_title(name: &str) -> String {
    format!("Setup command · {name}")
}

const SETUP_NAMED: &str = "Setup";

/// The project's actions as they are to be kept, `kept` as the project held them, with the setup command typed: it
/// keeps its id and whatever else the project's record says of it, a new one is named "Setup", and an empty one
/// goes.
pub fn setup_actions(kept: &[ProjectAction], command: &str, waits: bool) -> Vec<ProjectAction> {
    let command = command.trim().to_owned();
    let mut actions = kept.to_vec();
    let at = actions.iter().position(|action| action.run_on_worktree_create);
    match (at, command.is_empty()) {
        (Some(at), true) => {
            actions.remove(at);
        }
        (Some(at), false) => (actions[at].command, actions[at].agent_waits) = (command, waits),
        (None, true) => {}
        (None, false) => {
            let taken = |id: &str| actions.iter().any(|action| action.id == id);
            let id = (1..).map(|n| if n == 1 { "setup".to_owned() } else { format!("setup-{n}") });
            let id = id.into_iter().find(|id| !taken(id)).expect("some id is free");
            let (name, run_on_worktree_create, agent_waits) = (SETUP_NAMED.to_owned(), true, waits);
            actions.push(ProjectAction { id, name, command, run_on_worktree_create, agent_waits });
        }
    }
    actions
}
