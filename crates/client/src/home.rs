//! Home, the page an app shows with no thread open, as every app shows it: a new thread, placed where nothing else
//! placed it, which asks what to build. It goes to the project the user last sent a message in, and else to the one
//! most lately at work, of those on a machine a new thread goes to unasked; with no project, among the threads without
//! one. Only a new thread nothing has placed yet is placed here, and one the user placed stays where they put it.

use crate::client::Snapshot;
use crate::daemons::MachinesListed;
use crate::group::{Group, GroupKey};
use crate::keys::Command;
use crate::machine::{Machine, ProjectAt, Roster};
use crate::unsent::DraftOf;
use serde::{Deserialize, Serialize};

/// The project the user last sent a message in, as `interface.json` keeps it for every app on the machine. `machine`
/// is this machine's daemon's name for a member of its group, and `None` is this machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastProject {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    pub folder: String,
}

impl LastProject {
    /// The machine and folder it names, where its machine is still in the group.
    pub fn at(&self, machines: &Roster) -> Option<(Machine, &str)> {
        let machine = match &self.machine {
            Some(name) => machines.named(name)?,
            None => Machine::HERE,
        };
        Some((machine, &self.folder))
    }
}

/// The machine and folder of the project a new thread goes to by default: the last project used, at the checkout its
/// group starts new threads in, and else the first project of the list, in the list's order, with a project on a
/// machine not `avoided`. Never `besides`, a project that is going. `groups` are every group, in the list's order.
pub fn home(
    groups: &[Group],
    last: Option<(Machine, &str)>,
    besides: Option<ProjectAt>,
    avoided: &[Machine],
) -> Option<(Machine, String)> {
    last_used(groups, last, besides, avoided).or_else(|| recent(groups, besides, avoided))
}

/// The last project used, at the checkout its group starts new threads in from its machine.
pub fn last_used(
    groups: &[Group],
    last: Option<(Machine, &str)>,
    besides: Option<ProjectAt>,
    avoided: &[Machine],
) -> Option<(Machine, String)> {
    let (machine, folder) = last?;
    let holds = |group: &&Group| group.members().any(|(at, kept)| at.machine == machine && kept.folder == folder);
    let (at, project) = groups.iter().find(holds)?.starts_on(machine, avoided)?;
    (Some(at) != besides && !avoided.contains(&at.machine)).then(|| (at.machine, project.folder.clone()))
}

/// The first project of the list with a project on a machine not `avoided`.
pub fn recent(groups: &[Group], besides: Option<ProjectAt>, avoided: &[Machine]) -> Option<(Machine, String)> {
    groups.iter().find_map(|group| {
        let (at, project) = group.members().find(|(at, _)| Some(*at) != besides && !avoided.contains(&at.machine))?;
        Some((at.machine, project.folder.clone()))
    })
}

/// What decides where a new thread nothing placed goes now.
pub struct Finding<'a> {
    /// Every group, in the list's order.
    pub groups: &'a [Group<'a>],
    pub last: Option<(Machine, &'a str)>,
    pub avoided: &'a [Machine],
    /// Whether a machine that is up has yet to list its projects, so that only the last project used is known to be
    /// there: the rest of the list may still change.
    pub unlisted: bool,
    /// Where a thread without a project starts: its machine, and that machine's folder for such threads.
    pub alone: Option<(Machine, String)>,
    /// Whether the new thread is already in a project's folder on a machine new threads go to unasked, which it leaves
    /// for a project and never for no project.
    pub placed: bool,
}

impl Finding<'_> {
    /// Where the new thread goes. One placed without a project goes on being placed, as a project may be listed yet;
    /// one placed in a project stays there.
    pub fn found(&self) -> Option<(Machine, String)> {
        match self.unlisted {
            true => last_used(self.groups, self.last, None, self.avoided),
            false => {
                home(self.groups, self.last, None, self.avoided).or_else(|| self.alone.clone().filter(|_| !self.placed))
            }
        }
    }
}

/// The placing of the new thread a page shows, for as long as it is home's to place: until it is in a project or the
/// user has placed it, and again where its project goes with it in it.
#[derive(Debug)]
pub struct Placing {
    homing: bool,
    /// Where home last placed it, by which a place the user chose is told from home's own.
    placed: Option<(Machine, String)>,
    /// The project the new thread is in, which tells whether a project gone took it.
    within: Option<ProjectAt>,
    only_in_projects: bool,
}

impl Default for Placing {
    fn default() -> Self {
        Self { homing: true, placed: None, within: None, only_in_projects: false }
    }
}

impl Placing {
    /// In an app that starts no thread without a project, as a phone's does not: never among those without one, however
    /// lately one of them was at work.
    pub fn only_in_projects() -> Self {
        Self { only_in_projects: true, ..Self::default() }
    }

    /// Whether the new thread is home's to place.
    pub fn homing(&self) -> bool {
        self.homing
    }

    /// Where the app is now to move the new thread the page shows on `machine`, where home places it, noting whether
    /// the user has. `held` says that something else, as a setup under way, places it for now.
    pub fn place(
        &mut self,
        snapshot: &Snapshot,
        machine: Machine,
        last: Option<&LastProject>,
        held: bool,
    ) -> Option<(Machine, String)> {
        let list = snapshot.list();
        let new = snapshot.new_thread();
        let folder = new.choices.folder;
        let here = (machine, folder.clone());
        let project = list.project_in(machine, &folder).map(|project| ProjectAt::new(machine, project.id));
        let gone = self.within.is_some() && project.is_none() && list.listed.contains(&machine);
        if gone {
            self.homing = true;
        } else if !folder.is_empty() && self.placed.as_ref() != Some(&here) {
            self.homing = false;
        }
        self.within = project;
        // Whether a machine is one a new thread goes to is not known until its daemon has said its kind.
        if !self.homing || !snapshot.draft(DraftOf::New).is_empty() || snapshot.reachability().is_none() {
            return None;
        }
        if !gone && held {
            return None;
        }
        let (mut groups, roster, avoided) = (snapshot.groups(&list), snapshot.roster(), snapshot.avoided());
        let mut alone = new.starts_alone;
        if self.only_in_projects {
            groups.retain(|group| group.key != GroupKey::NoProject);
            alone = None;
        }
        let scratch = |machine| snapshot.offer(machine).and_then(|offer| offer.scratch);
        let finding = Finding {
            groups: &groups,
            last: last.and_then(|last| last.at(&roster)),
            avoided: &avoided,
            unlisted: snapshot.unlisted(),
            alone: alone.and_then(|machine| Some((machine, scratch(machine)?))),
            placed: !gone && !folder.is_empty() && !avoided.contains(&machine),
        };
        // A new thread whose project went goes home, or else to no folder at all.
        let found = finding.found().or_else(|| gone.then(|| (Machine::HERE, String::new())));
        // Asked once: the library moves the new thread on its own thread, so the snapshot may not show it moved yet.
        let found = found.filter(|found| *found != here && self.placed.as_ref() != Some(found))?;
        self.homing = found.1.is_empty() || scratch(found.0).as_deref() == Some(found.1.as_str());
        self.placed = Some(found.clone());
        Some(found)
    }
}

/// A controller with no peers needs a machine before it can offer a project, so home asks for one.
pub fn controller_setup<'a>(listed: Option<&'a MachinesListed>, machines: &Roster) -> Option<&'a MachinesListed> {
    listed.filter(|group| group.members.is_empty() && machines.is_controller(Machine::HERE))
}

/// Whether pairing would join this machine to a group, where it is alone and no hub, rather than add one to its own.
pub fn joining(group: &MachinesListed) -> bool {
    group.members.is_empty() && !group.is_hub
}

pub fn pairing_title(group: &MachinesListed) -> &'static str {
    if joining(group) { "Form or join a group" } else { "Add machine" }
}

/// What a new thread's page asks above its message box.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Headline {
    SettingUpWorktree,
    Thinking,
    /// In no project.
    WorkOn,
    /// Nothing, while the projects a new thread could go to are still to be listed.
    Waiting,
    /// In no folder at all: add a project, or, on a controller with no peers, join a group or add a machine.
    Unplaced(&'static str),
    /// In the project of that name.
    BuildIn(String),
    /// In a project whose name is not known.
    Build,
}

/// Leads the project's name, which the app shows set apart and which chooses another project.
pub const BUILD_IN: &str = "What should we build in ";

/// Where the project's name is not known, or does not fit.
pub const BUILD: &str = "What should we build?";

/// What the new thread's page stands as, for what it asks.
pub struct NewPage<'a> {
    /// Whether its first message was sent and the thread is not yet made.
    pub starting: bool,
    pub worktree: bool,
    /// Whether it is of no project.
    pub alone: bool,
    /// Whether it is in no folder at all.
    pub unplaced: bool,
    /// Whether it waits to be placed while the projects are listed.
    pub awaiting: bool,
    /// The name of the project it is in.
    pub project: Option<&'a str>,
    /// Of a controller with no peers.
    pub pairing: Option<&'a MachinesListed>,
}

impl NewPage<'_> {
    pub fn headline(&self) -> Headline {
        match self.project {
            _ if self.starting && self.worktree => Headline::SettingUpWorktree,
            _ if self.starting => Headline::Thinking,
            _ if self.alone => Headline::WorkOn,
            _ if self.unplaced && self.awaiting => Headline::Waiting,
            _ if self.unplaced => Headline::Unplaced(self.pairing.map_or("Add a project to start", pairing_title)),
            Some(project) => Headline::BuildIn(project.to_owned()),
            None => Headline::Build,
        }
    }

    /// What is offered beside the headline.
    pub fn aside(&self) -> Option<Aside> {
        match () {
            () if self.unplaced && self.pairing.is_some() => Some(Aside::Pair),
            () if self.alone => Some(Aside::ChooseProject),
            () if !self.starting && !self.unplaced => Some(Aside::WithoutProject),
            () => None,
        }
    }

    /// What choosing the headline does: the project it names or asks for is chosen, or, on a controller with no peers,
    /// a machine is joined or added.
    pub fn chooses(&self) -> Option<Command> {
        match self.headline() {
            Headline::Unplaced(_) if self.pairing.is_some() => Some(Command::Pair),
            Headline::Unplaced(_) | Headline::BuildIn(_) => Some(Command::Project),
            _ => None,
        }
    }
}

impl Headline {
    /// Its words, with the project's name where it names one.
    pub fn words(&self) -> (&'static str, Option<&str>) {
        match self {
            Self::SettingUpWorktree => ("Setting up worktree…", None),
            Self::Thinking => ("Thinking", None),
            Self::WorkOn => ("What should we work on?", None),
            Self::Waiting => ("", None),
            Self::Unplaced(asks) => (asks, None),
            Self::BuildIn(project) => (BUILD_IN, Some(project)),
            Self::Build => (BUILD, None),
        }
    }
}

/// Offered beside the headline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Aside {
    /// By Enter, as the headline chooses.
    Pair,
    ChooseProject,
    WithoutProject,
}

impl Aside {
    pub fn words(self) -> &'static str {
        match self {
            Self::Pair => "connect via Tailscale or a code",
            Self::ChooseProject => "choose a project",
            Self::WithoutProject => "start without a project",
        }
    }

    /// The action beside the headline. Pairing uses the headline's action.
    pub fn command(self) -> Option<Command> {
        match self {
            Self::Pair => None,
            Self::ChooseProject => Some(Command::Project),
            Self::WithoutProject => Some(Command::NewWithoutProject),
        }
    }
}
