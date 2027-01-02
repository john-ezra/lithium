//! The chooser: one dialog shown as several kinds, each choosing what a thread runs on. It chooses the model of the
//! thread the page shows or of its new thread, and with it the provider, as every agent's models are listed together;
//! how hard that model reasons; the permission mode and plan; the machine and workspace a new thread starts in; and a
//! project's defaults for its new threads. It also lists the project's workflows alone, which answer a thread in an
//! agent's place. What it lists, in what order, what it marks as chosen or starred, where its cursor starts, what a
//! choice takes, and when it can be opened at all are written here once, and every app draws it. Where it chooses the
//! model or the workflow alone, what is typed filters them, and the app holds that in a field of its own.
//!
//! An app reads what it needs of the page through [`Facts`], and the models the agents list through [`Models`], each
//! implemented over whatever the app reads from.

use crate::daemons::DaemonOffer;
use crate::data::{fold_search_query, score_search_terms};
use crate::keys::{Command, Hint, entry_of};
use crate::machine::{FolderAt, Machine, ProjectAt, ThreadAt};
use crate::models::Catalog;
use crate::new_thread::NewThread;
pub use crate::new_thread::Placement;
use crate::revision::Revision;
use lithium_protocol::{
    Account, Action, BranchList, DefaultModel, Defaults, GitStanding, Head, Model, ModelList, ModelOption, OptionValue,
    Options, ProjectId, RememberedChoice, RuntimeMode, Selection, Thread, WORKFLOW_AGENT,
};
use std::collections::BTreeMap;
use std::sync::Arc;

pub fn mode_name(mode: RuntimeMode) -> &'static str {
    match mode {
        RuntimeMode::ApprovalRequired => "Supervised",
        RuntimeMode::AutoAcceptEdits => "Auto-accept edits",
        RuntimeMode::Auto => "Auto",
        RuntimeMode::FullAccess => "Full access",
    }
}

pub fn mode_description(mode: RuntimeMode) -> &'static str {
    match mode {
        RuntimeMode::ApprovalRequired => "Ask before commands and file changes.",
        RuntimeMode::AutoAcceptEdits => "Auto-approve edits, ask before other actions.",
        RuntimeMode::Auto => "Approve routine actions if supported, else ask.",
        RuntimeMode::FullAccess => "Allow commands and edits without prompts.",
    }
}

pub const PLAN: &str = "Plan";
const PLAN_DESCRIPTION: &str = "Propose a plan before changing anything.";

const UNSET: &str = "Not set";

impl Placement {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Folder => "Current folder",
            Self::Isolated => "Isolated copy",
            Self::Worktree => "New worktree",
        }
    }
}

pub const ASKS: &str = "Search models...";
const NONE_FOUND: &str = "No matching models.";

const ASKS_WORKFLOWS: &str = "Search workflows...";
const NO_WORKFLOWS_FOUND: &str = "No matching workflows.";
const NO_WORKFLOWS: &str = "This project has no workflows.";
const MAKE_A_WORKFLOW: &str = "To get one, ask an agent in a project thread to make it.";

const KEYS: &[Hint] = &[Hint::own("enter", "choose"), Hint::own("esc", "back"), Hint::own("↑↓", "move")];

/// The key that stars the model under the cursor, or takes its star away. Held with Ctrl, so that the letter alone is
/// typed into a search.
pub const STAR: &str = "ctrl+f";

pub fn favorite_hint(starred: bool) -> Hint {
    Hint::control(STAR, if starred { "unstar" } else { "star" })
}

/// Whether what is typed finds the model, listed by the agent shown as `agent`: each word typed starts a word of the
/// model's name or of the agent's. `query` is folded as [`fold_search_query`] folds it, and finds every model while
/// it is empty.
fn found(query: &str, agent: &str, model: &Model) -> bool {
    query.is_empty() || score_search_terms(query, &[&format!("{} {agent}", model.name)], false).is_some()
}

/// The models each machine's agents list, and the user's favorites among them, as the app reads them.
pub trait Models {
    /// Moves whenever any list or favorite does.
    fn revision(&self) -> Revision;
    fn list(&self, machine: Machine, agent: &str) -> Option<ModelList>;
    /// Where the agent's models were last listed, whether or not they differ from those before.
    fn listed_at(&self, machine: Machine, agent: &str) -> Option<Revision>;
    fn favorite(&self, machine: Machine, agent: &str, id: &str) -> bool;
}

impl Models for Catalog {
    fn revision(&self) -> Revision {
        Catalog::revision(self)
    }

    fn list(&self, machine: Machine, agent: &str) -> Option<ModelList> {
        Catalog::list(self, machine, agent)
    }

    fn listed_at(&self, machine: Machine, agent: &str) -> Option<Revision> {
        Catalog::listed_at(self, machine, agent)
    }

    fn favorite(&self, machine: Machine, agent: &str, id: &str) -> bool {
        Catalog::favorite(self, machine, agent, id)
    }
}

/// What the chooser reads of the page it chooses for: the thread it shows, a side chat beside it, or its new thread.
pub trait Facts {
    /// The machine of the thread, or the one the new thread would start on.
    fn on(&self) -> Machine;
    /// The thread chosen for, if it is not the new thread.
    fn shown(&self) -> Option<ThreadAt>;
    /// Whether the daemon of the page can be told of the thread shown.
    fn reachable(&self) -> bool;
    /// Whether the new thread was sent and is not yet made.
    fn starting(&self) -> bool;
    /// The agent the next message of the thread shown would run on, or the one the new thread would start on.
    fn agent(&self) -> Option<String>;
    /// What that next message would run on, where its agent takes a choice.
    fn selection(&self) -> Option<Selection>;
    fn offered(&self, machine: Machine) -> Option<DaemonOffer>;
    /// The project of the thread shown, or the one the new thread would start in, on the page's machine.
    fn project(&self) -> Option<ProjectId>;
    /// The user's choices for the new thread.
    fn new_thread(&self) -> Arc<NewThread>;
    fn thread_shown(&self) -> Option<Arc<Thread>>;
    /// Where the new thread the page shows could run, with its folder on each machine; nothing for a thread.
    fn run_on(&self) -> Vec<FolderAt>;
    /// The project of the new thread the page shows, where another machine could be given it; nothing for a thread.
    fn addable(&self) -> Option<ProjectAt>;
    /// Whether the page shows a new thread that can start in a new worktree.
    fn offers_worktree(&self) -> bool;
    fn offers_copy(&self) -> bool;
    /// The machines no new thread starts on unless the user picks them.
    fn avoided(&self) -> Vec<Machine>;
    fn head(&self, at: &FolderAt) -> Option<GitStanding>;
    fn machine_name(&self, machine: Machine) -> String;
    /// The branches of the folder on the page's machine.
    fn branches(&self, folder: &str) -> Option<BranchList>;
    /// The branch the folder on the page's machine is moving to, by the name it shows by until the daemon answers.
    fn switching(&self, folder: &str) -> Option<String>;
    /// The branch the new thread's worktree would start from.
    fn new_base(&self) -> Option<String>;
}

/// Whether the page's new thread has no provider to start on, so that choosing a model is choosing providers.
pub fn needs_provider(facts: &impl Facts) -> bool {
    let on = facts.on();
    if facts.shown().is_some() || facts.starting() || !facts.reachable() || facts.avoided().contains(&on) {
        return false;
    }
    let Some(offer) = facts.offered(on) else { return false };
    // The built-in test agent has no provider. Leave an unknown explicit name to the daemon to explain.
    offer.agent_names.is_empty()
        && !offer.accounts.is_empty()
        && facts.agent().is_none_or(|agent| offer.accounts.iter().any(|account| account.id == agent))
}

/// What used to run the thread, and whether the machine offers a replacement.
pub struct RemovedAgent {
    pub name: &'static str,
    pub can_choose: bool,
}

/// The next message's agent, so picking another one clears the notice before sending.
pub fn removed_agent(facts: &impl Facts) -> Option<RemovedAgent> {
    facts.shown()?;
    let agent = facts.agent()?;
    Account::label_from_id(&agent)?;
    let offer = facts.offered(facts.on())?;
    let name = offer.removed(&agent)?;
    Some(RemovedAgent { name, can_choose: offer.accounts.iter().any(Account::active) })
}

/// Whether the page's machine says it does not run the new thread's agent. Starting is then the daemon's to refuse,
/// which says what to check, so a new installation's permissions are not asked for a thread that cannot start.
pub fn refuses_agent(facts: &impl Facts) -> bool {
    let offer = facts.offered(facts.on());
    facts.shown().is_none() && facts.agent().zip(offer).is_some_and(|(agent, offer)| !offer.runs(&agent))
}

/// Whether the command, one of those the chooser owns, can run now.
pub fn available(facts: &impl Facts, command: Command) -> bool {
    match command {
        Command::Model | Command::Effort | Command::Mode | Command::Workflow => can_choose(facts, command),
        Command::Worktree => !facts.starting() && facts.offers_worktree(),
        Command::Host => !facts.starting() && (can_choose_host(facts) || facts.reachable() && facts.offers_copy()),
        _ => false,
    }
}

/// What the palette calls the command, where it says more than the table's title.
pub fn title(facts: &impl Facts, command: Command) -> &'static str {
    match command {
        Command::Model if needs_provider(facts) => "Choose an agent",
        Command::Host if facts.offers_copy() && !can_choose_host(facts) => "Choose workspace",
        Command::Worktree if wants_worktree(facts) => "Start without a worktree",
        command => entry_of(command).title,
    }
}

pub fn can_choose(facts: &impl Facts, command: Command) -> bool {
    (command == Command::Model && needs_provider(facts))
        || (choosing(facts, command).is_some()
            && (facts.shown().is_none() || facts.thread_shown().is_some_and(|thread| thread.allows(Action::Send))))
}

fn can_change_host(facts: &impl Facts) -> bool {
    facts.run_on().iter().any(|at| at.machine != facts.on())
}

/// Whether there is a machine to choose for the new thread: one with its project, or one that could be given it.
pub(crate) fn can_choose_host(facts: &impl Facts) -> bool {
    can_change_host(facts) || facts.addable().is_some()
}

/// Whether the new thread the page shows is to start in a new worktree.
pub fn wants_worktree(facts: &impl Facts) -> bool {
    facts.shown().is_none() && facts.new_thread().worktree
}

pub fn toggle_worktree(facts: &impl Facts) -> Placement {
    if wants_worktree(facts) { Placement::Folder } else { Placement::Worktree }
}

fn placements(facts: &impl Facts) -> Vec<Placement> {
    let mut choices = Vec::new();
    if facts.reachable() && (facts.offers_copy() || facts.offers_worktree()) {
        choices.push(Placement::Folder);
        if facts.offers_copy() {
            choices.push(Placement::Isolated);
        }
        if facts.offers_worktree() {
            choices.push(Placement::Worktree);
        }
    }
    choices
}

pub fn can_place(facts: &impl Facts, placement: Placement) -> bool {
    !facts.starting() && facts.new_thread().placement() != placement && placements(facts).contains(&placement)
}

/// Whether a workflow can answer the next message: a new thread's, or that of a thread which already runs them. An
/// agent's thread goes on with an agent.
fn takes_workflow(facts: &impl Facts, agent: &str) -> bool {
    (facts.shown().is_none() || agent == WORKFLOW_AGENT)
        && !needs_provider(facts)
        && facts.offered(facts.on()).is_some_and(|offered| offered.runs_workflows())
}

/// What the page's thread, or its new thread, runs on, and its agent, while it can be chosen.
fn choosing(facts: &impl Facts, command: Command) -> Option<(Selection, String)> {
    if !facts.reachable() || facts.starting() {
        return None;
    }
    let agent = facts.agent()?;
    if command == Command::Workflow && !takes_workflow(facts, &agent) {
        return None;
    }
    if let Some(offered) = facts.offered(facts.on())
        && (offered.removed(&agent).is_some()
            || offered.accounts.iter().any(|account| account.id == agent && !account.active()))
    {
        // Let the user redirect an unsent draft or a thread explicitly, without silently switching where it goes.
        if !matches!(command, Command::Model | Command::Workflow) || !offered.accounts.iter().any(Account::active) {
            return None;
        }
        let new = facts.new_thread();
        let (mode, plan) = match facts.shown() {
            Some(_) => facts.selection().map(|held| (held.mode, held.plan))?,
            None => (new.mode.unwrap_or(offered.default_mode), new.plan.unwrap_or(false)),
        };
        return Some((Selection { mode, plan, ..Selection::default() }, agent));
    }
    Some((facts.selection()?, agent))
}

/// Each machine the new thread could run on, named with the branch its checkout there is on.
pub fn checkouts(facts: &impl Facts) -> Vec<(Machine, String)> {
    let checkout = |at: FolderAt| {
        let name = facts.machine_name(at.machine);
        let label = match facts.head(&at) {
            Some(GitStanding::At(Head::Branch(head) | Head::Detached(head))) => format!("{name} · {head}"),
            Some(GitStanding::Outside) => name,
            Some(GitStanding::Unsaid) => format!("{name} · branch unknown"),
            None => format!("{name} · checking branch"),
        };
        (at.machine, label)
    };
    facts.run_on().into_iter().map(checkout).collect()
}

fn only_workspace(machines: &[(Machine, String)], on: Machine, addable: Option<ProjectAt>) -> bool {
    addable.is_none() && matches!(machines, [(machine, _)] if *machine == on)
}

/// What the chooser is opened to choose.
pub enum Subject {
    /// On one agent, or, for a thread that has not started, on any of `agents`.
    Model {
        agents: Vec<String>,
        agent: String,
        selection: Selection,
        reported: Option<String>,
        effort: bool,
    },
    Mode {
        agent: String,
        selection: Selection,
    },
    /// In place of `agent`, or of the workflow chosen before where that is what it names.
    Workflow {
        agent: String,
        selection: Selection,
    },
    /// `mode` is the one they start in where the project names none.
    Defaults {
        title: String,
        agents: Vec<String>,
        defaults: Defaults,
        mode: RuntimeMode,
    },
    /// `placements` is empty where no workspace can be chosen.
    RunOn {
        machines: Vec<(Machine, String)>,
        on: Machine,
        placements: Vec<Placement>,
        selected: Placement,
        addable: Option<ProjectAt>,
    },
}

/// What came of a key or a click.
#[derive(Debug, PartialEq, Eq)]
pub enum Taken {
    /// From the thread's next message, on the agent of this name; `part` is the part chosen. The chooser goes.
    Took {
        agent: String,
        selection: Selection,
        part: Part,
    },
    /// As [`Taken::Took`], but the chooser stays shown, on how hard the model picked reasons.
    Picked {
        agent: String,
        selection: Selection,
    },
    /// The project's defaults, as now chosen.
    Defaults(ProjectAt, Defaults),
    Machine(Machine),
    /// Another machine is to be given the project, on the page Settings has for it.
    Add(ProjectAt),
    Worktree(Placement),
}

/// The part of what a thread runs on that a choice changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Model,
    Mode,
    Plan,
}

enum Shows {
    Model,
    Effort,
    Mode,
    Workflow,
    FirstPermissions(String),
    /// `own` is the project's mode, if it names one; `all` is the mode for every project, which they start in where it
    /// names none.
    Defaults {
        title: String,
        own: Option<RuntimeMode>,
        all: RuntimeMode,
    },
    RunOn {
        machines: Vec<(Machine, String)>,
        on: Machine,
        placements: Vec<Placement>,
        selected: Placement,
        addable: Option<ProjectAt>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    /// The agent's name.
    Model(String, Model),
    /// The option's id.
    Value(String, OptionValue),
    Mode(RuntimeMode),
    Plan,
    NoModel,
    NoMode,
    Machine(Machine),
    /// Another machine for the project, by its checkout here.
    Add(ProjectAt),
    Worktree(Placement),
}

/// A row of the chooser, top down, as every app shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    Heading(String),
    /// An agent's name over its models, where several agents are listed.
    Agent(String),
    /// Said in place of choices, as while the agent is asked which models it offers.
    Said(String),
    Choice(Choice),
}

/// What the chooser shows and where its cursor is. An app holds one, opens it, offers it each key it uses, and draws
/// its [`Chooser::rows`].
pub struct Chooser {
    /// In the daemon's order.
    agents: Vec<String>,
    /// `None` where a project's defaults name no model.
    agent: Option<String>,
    selection: Selection,
    /// By id, as the thread's program reports it.
    reported: Option<String>,
    shows: Shows,
    /// Where the models stood as the chooser showed, which asks for every agent's models afresh: a list from before
    /// is not shown.
    shown_at: Revision,
    /// The machine whose models it lists.
    on: Machine,
    /// For the options last chosen with each model.
    remembered: BTreeMap<String, RememberedChoice>,
    /// By the agent's name.
    names: BTreeMap<String, String>,
    cursor: Option<Choice>,
    /// Until the user acts, follow the first available favorite as providers answer.
    placed: bool,
    /// As typed, which filters the models.
    typed: String,
    /// The project whose defaults show.
    defaults: Option<ProjectAt>,
    /// The thread chosen for, where it is not the page's new thread: the page's own, or a side chat's.
    thread: Option<ThreadAt>,
    /// The project chosen for, whose workflows are listed.
    project: Option<ProjectId>,
}

impl Default for Chooser {
    fn default() -> Self {
        Self {
            agents: Vec::new(),
            agent: None,
            selection: Selection::default(),
            reported: None,
            shows: Shows::Model,
            shown_at: Revision::default(),
            on: Machine::HERE,
            remembered: BTreeMap::new(),
            names: BTreeMap::new(),
            cursor: None,
            placed: false,
            typed: String::new(),
            defaults: None,
            thread: None,
            project: None,
        }
    }
}

impl Chooser {
    /// Opened by the command, on `facts`, which are of `thread` where it names one. `false` where there is nothing to
    /// choose, and the chooser is not to show. The app then asks for the models of each of [`Chooser::agents`], and,
    /// where it [`Chooser::runs_on`], where each of the checkouts stands.
    pub fn open(
        &mut self,
        facts: &impl Facts,
        models: &impl Models,
        command: Command,
        thread: Option<ThreadAt>,
    ) -> bool {
        let (on, offered) = (facts.on(), facts.offered(facts.on()));
        let subject = match (command, choosing(facts, command)) {
            (Command::Host, _) => {
                let machines = checkouts(facts);
                Subject::RunOn {
                    machines,
                    on,
                    placements: placements(facts),
                    selected: facts.new_thread().placement(),
                    addable: facts.addable(),
                }
            }
            (_, None) => return false,
            (Command::Mode, Some((selection, agent))) => Subject::Mode { agent, selection },
            (Command::Workflow, Some((selection, agent))) => Subject::Workflow { agent, selection },
            (_, Some((selection, agent))) => {
                let effort = command == Command::Effort;
                let agents = match &offered {
                    Some(offered) if !effort => match facts.shown() {
                        None => offered.offered_to_start(Some(&agent)),
                        // What a thread of it runs next is another workflow, and never an agent.
                        Some(_) if agent == WORKFLOW_AGENT => vec![agent.clone()],
                        Some(_) => offered.offered_to_choose(Some(&agent)),
                    },
                    _ => vec![agent.clone()],
                };
                let shown = facts.thread_shown().filter(|thread| thread.agent == agent);
                let reported = shown.and_then(|thread| thread.settings.model.as_deref().map(str::to_owned));
                Subject::Model { agents, agent, selection, reported, effort }
            }
        };
        self.thread = thread;
        self.project = facts.project();
        self.show(models, on, None, subject, offered.as_ref());
        true
    }

    /// Shows the subject, listing the models of the agents on `on`; `defaults` is the project whose defaults it
    /// chooses.
    pub fn show(
        &mut self,
        models: &impl Models,
        on: Machine,
        defaults: Option<ProjectAt>,
        choosing: Subject,
        offered: Option<&DaemonOffer>,
    ) {
        self.shown_at = models.revision();
        self.on = on;
        self.remembered = offered.map(|offered| offered.remembered.clone()).unwrap_or_default();
        self.names = offered.map(DaemonOffer::names).unwrap_or_default();
        self.defaults = defaults;
        self.typed.clear();
        match choosing {
            Subject::Model { agents, agent, selection, reported, effort } => {
                (self.cursor, self.placed) = (None, false);
                (self.agents, self.agent, self.selection, self.reported) = (agents, Some(agent), selection, reported);
                self.shows = if effort { Shows::Effort } else { Shows::Model };
            }
            Subject::Mode { agent, selection } => {
                (self.cursor, self.placed) = (Some(Choice::Mode(selection.mode)), true);
                (self.agents, self.agent, self.selection, self.reported) = (Vec::new(), Some(agent), selection, None);
                self.shows = Shows::Mode;
            }
            Subject::Workflow { agent, selection } => {
                (self.cursor, self.placed) = (None, false);
                (self.agents, self.agent, self.selection, self.reported) =
                    (vec![WORKFLOW_AGENT.to_owned()], Some(agent), selection, None);
                self.shows = Shows::Workflow;
            }
            Subject::Defaults { title, agents, defaults, mode } => {
                (self.cursor, self.placed) = (Some(Choice::NoModel), true);
                let (agent, selection) = match defaults.model {
                    Some(DefaultModel { agent, model, options }) => {
                        (Some(agent), Selection { model: Some(model), options, ..Selection::default() })
                    }
                    None => (None, Selection::default()),
                };
                (self.agents, self.agent, self.selection, self.reported) = (agents, agent, selection, None);
                self.shows = Shows::Defaults { title, own: defaults.mode, all: mode };
            }
            Subject::RunOn { machines, on, placements, selected, addable } => {
                let current = machines.iter().find(|(machine, _)| *machine == on).or_else(|| machines.first());
                self.cursor = if only_workspace(&machines, on, addable) {
                    Some(Choice::Worktree(selected))
                } else {
                    current.map(|(machine, _)| Choice::Machine(*machine))
                };
                self.placed = true;
                (self.agents, self.agent, self.selection, self.reported) =
                    (Vec::new(), None, Selection::default(), None);
                self.shows = Shows::RunOn { machines, on, placements, selected, addable };
            }
        }
    }

    /// Keep the draft's model and options. Only an explicit choice will change its permissions.
    pub fn first_permissions(&mut self, machine: &str) {
        self.shows = Shows::FirstPermissions(machine.to_owned());
        self.selection.mode = RuntimeMode::ApprovalRequired;
        self.cursor = Some(Choice::Mode(self.selection.mode));
    }

    pub fn is_first_permissions(&self) -> bool {
        matches!(self.shows, Shows::FirstPermissions(_))
    }

    /// The agents whose models it lists.
    pub fn agents(&self) -> &[String] {
        &self.agents
    }

    /// The machine whose models it lists.
    pub fn on(&self) -> Machine {
        self.on
    }

    /// The thread its choices go to, or `None` for the page's new thread.
    pub fn thread(&self) -> Option<ThreadAt> {
        self.thread
    }

    /// Whether it chooses where the new thread runs, whose checkouts are named by the branch each is on.
    pub fn runs_on(&self) -> bool {
        matches!(self.shows, Shows::RunOn { .. })
    }

    /// The command it shows as, as the keys view names it.
    pub fn opened_by(&self) -> Command {
        match self.shows {
            Shows::Effort => Command::Effort,
            Shows::Mode | Shows::FirstPermissions(_) => Command::Mode,
            Shows::Workflow => Command::Workflow,
            Shows::RunOn { .. } => Command::Host,
            Shows::Model | Shows::Defaults { .. } => Command::Model,
        }
    }

    /// Of the project whose defaults it chooses, which Escape goes back to.
    pub fn defaults(&self) -> Option<ProjectAt> {
        self.defaults
    }

    /// The checkouts as now named: says whether any moved.
    pub fn checkouts_moved(&mut self, latest: Vec<(Machine, String)>) -> bool {
        let Shows::RunOn { machines, .. } = &mut self.shows else { return false };
        if *machines == latest {
            return false;
        }
        *machines = latest;
        true
    }

    /// Whether what is typed filters what it lists, which the app then takes in a field: while it chooses the model or
    /// the workflow alone.
    pub fn searches(&self) -> bool {
        matches!(self.shows, Shows::Model | Shows::Workflow)
    }

    /// What that field says while it is empty.
    pub fn asks(&self) -> &'static str {
        if matches!(self.shows, Shows::Workflow) { ASKS_WORKFLOWS } else { ASKS }
    }

    /// What is typed changed: the cursor goes to the first model found, and back to where it opened once nothing is
    /// typed.
    pub fn typed(&mut self, models: &impl Models, typed: &str) {
        if !self.searches() || self.typed == typed {
            return;
        }
        self.typed = typed.to_owned();
        (self.cursor, self.placed) = (None, false);
        self.listed(models);
    }

    /// As the agents' models are listed: until the user acts, the cursor goes to the first favorite listed, or else the
    /// model chosen, to the first model found while something is typed, and on how hard the model reasons where that
    /// shows.
    pub fn listed(&mut self, models: &impl Models) {
        if self.placed {
            return;
        }
        if !fold_search_query(&self.typed).is_empty() {
            self.cursor = self.choices(models).into_iter().next();
            return;
        }
        if matches!(self.shows, Shows::Effort) {
            self.cursor = self.reasoning(models);
            return;
        }
        for agent in &self.agents {
            if let Some(model) = self.listed_models(models, agent).into_iter().find(|m| self.favorite(models, agent, m))
            {
                self.cursor = Some(Choice::Model(agent.clone(), model));
                return;
            }
        }
        if let Some((agent, model)) = self.current(models)
            && self.agents.contains(&agent)
            && let Some(listed) = self.listed_models(models, &agent).into_iter().find(|listed| listed.id == model)
        {
            self.cursor = Some(Choice::Model(agent, listed));
        } else if self.replacing_agent() || matches!(self.shows, Shows::Workflow) {
            self.cursor = self.choices(models).into_iter().next();
        }
    }

    /// The cursor goes `by` choices down, or up where negative, stopping at either end.
    pub fn step(&mut self, models: &impl Models, by: isize) {
        let choices = self.choices(models);
        let at = choices.iter().position(|choice| Some(choice) == self.cursor.as_ref());
        let to = at.map_or(0, |at| at.saturating_add_signed(by).min(choices.len().saturating_sub(1)));
        if let Some(choice) = choices.get(to) {
            (self.cursor, self.placed) = (Some(choice.clone()), true);
        }
    }

    /// The cursor goes to the choice, as a click puts it there.
    pub fn point(&mut self, choice: Choice) {
        (self.cursor, self.placed) = (Some(choice), true);
    }

    /// The model the cursor is on, whose star the user toggles, by the machine and agent it is listed for.
    pub fn starring(&mut self) -> Option<(Machine, String, String)> {
        let Some(Choice::Model(agent, model)) = &self.cursor else { return None };
        self.placed = true;
        Some((self.on, agent.clone(), model.id.clone()))
    }

    /// The choice the cursor is on is taken.
    pub fn choose(&mut self, models: &impl Models) -> Option<Taken> {
        let choices = self.choices(models);
        let at = choices.iter().position(|choice| Some(choice) == self.cursor.as_ref())?;
        let chose = self.take(models, &choices[at]);
        self.placed = true;
        chose
    }

    fn take(&mut self, models: &impl Models, choice: &Choice) -> Option<Taken> {
        let current = self.current(models);
        match choice {
            // The same model keeps its own options; another brings those last chosen with it.
            Choice::Model(agent, model) if current.as_ref().is_some_and(|(of, on)| of == agent && *on == model.id) => {
                self.selection.model = Some(model.id.clone());
            }
            Choice::Model(agent, model) => {
                let remembered = self.remembered.get(agent).map(|remembered| remembered.options_of(&model.id));
                self.selection.options =
                    if self.choosing_defaults() { Options::new() } else { remembered.unwrap_or_default() };
                (self.agent, self.selection.model) = (Some(agent.clone()), Some(model.id.clone()));
            }
            Choice::Value(option, value) => {
                // Pin the model even when it was implicit in the provider default.
                self.selection.model = current.map(|(_, model)| model);
                self.selection.options.insert(option.clone(), value.clone());
            }
            Choice::Mode(mode) => match &mut self.shows {
                Shows::Defaults { own, .. } => *own = Some(*mode),
                _ => self.selection.mode = *mode,
            },
            Choice::Plan => self.selection.plan = !self.selection.plan,
            Choice::NoModel => (self.agent, self.selection) = (None, Selection::default()),
            Choice::NoMode => {
                let Shows::Defaults { own, .. } = &mut self.shows else { return None };
                *own = None;
            }
            Choice::Machine(machine) => return Some(Taken::Machine(*machine)),
            Choice::Add(project) => return Some(Taken::Add(*project)),
            Choice::Worktree(worktree) => return Some(Taken::Worktree(*worktree)),
        }
        let Shows::Defaults { own, .. } = &self.shows else {
            let (agent, selection) = (self.agent.clone()?, self.selection.clone());
            if let (Choice::Model(..), Some(level)) = (choice, self.reasoning(models)) {
                self.shows = Shows::Effort;
                self.typed.clear();
                self.cursor = Some(level);
                return Some(Taken::Picked { agent, selection });
            }
            let part = match choice {
                Choice::Mode(_) => Part::Mode,
                Choice::Plan => Part::Plan,
                _ => Part::Model,
            };
            return Some(Taken::Took { agent, selection, part });
        };
        let model = self.agent.clone().zip(self.selection.model.clone());
        let model = model.map(|(agent, model)| DefaultModel { agent, model, options: self.selection.options.clone() });
        let project = self.defaults?;
        Some(Taken::Defaults(project, Defaults { model, mode: *own }))
    }

    fn current(&self, models: &impl Models) -> Option<(String, String)> {
        let agent = self.agent.clone()?;
        if let Some(model) = &self.selection.model {
            return Some((agent, model.clone()));
        }
        let list = self.list(models, &agent);
        let Some(ModelList::Listed { models, default, .. }) = list.as_ref() else { return None };
        let id = |id: Option<&String>| id.filter(|id| models.iter().any(|model| model.id == **id)).cloned();
        let model = (!self.choosing_defaults()).then(|| id(self.reported.as_ref()).or_else(|| id(default.as_ref())));
        Some((agent, model.flatten()?))
    }

    fn choosing_defaults(&self) -> bool {
        matches!(self.shows, Shows::Defaults { .. })
    }

    /// `None` until the agent's models are listed since the chooser showed.
    fn list(&self, models: &impl Models, agent: &str) -> Option<ModelList> {
        let listed = models.listed_at(self.on, agent).is_some_and(|at| at > self.shown_at);
        let mut list = listed.then(|| models.list(self.on, agent)).flatten()?;
        if let ModelList::Listed { models, .. } = &mut list {
            models.retain(|model| model.project.is_none() || model.project == self.project);
        }
        Some(list)
    }

    fn listed_models(&self, models: &impl Models, agent: &str) -> Vec<Model> {
        match self.list(models, agent) {
            Some(ModelList::Listed { models, .. }) => models,
            _ => Vec::new(),
        }
    }

    fn favorite(&self, models: &impl Models, agent: &str, model: &Model) -> bool {
        models.favorite(self.on, agent, &model.id)
    }

    fn offered(&self, models: &impl Models) -> Vec<ModelOption> {
        let Some((agent, model)) = self.current(models) else { return Vec::new() };
        match self.list(models, &agent) {
            Some(ModelList::Listed { mut options, .. }) => options.remove(&model).unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    /// The first option is how hard the model reasons, which its provider lists first.
    fn reasoning(&self, models: &impl Models) -> Option<Choice> {
        let offered = self.offered(models);
        let option = offered.first()?;
        let values: Vec<Choice> =
            option.values.iter().map(|value| Choice::Value(option.id.clone(), value.clone())).collect();
        values.iter().find(|choice| self.chosen(models, choice)).or(values.first()).cloned()
    }

    /// Top down.
    pub fn rows(&self, models: &impl Models) -> Vec<Row> {
        let mut rows = Vec::new();
        let modes = |choice: fn(RuntimeMode) -> Choice| RuntimeMode::ALL.map(move |mode| Row::Choice(choice(mode)));
        let heading = || Row::Heading("Permission mode".to_owned());
        match &self.shows {
            Shows::Model => self.model_rows(models, &mut rows),
            Shows::Effort => {
                self.option_rows(models, &mut rows);
                if rows.is_empty() {
                    let message = match self.agent.as_ref().and_then(|agent| self.list(models, agent)) {
                        None => "Asking the agent for its options.".to_owned(),
                        Some(ModelList::Unavailable { reason }) => reason,
                        Some(_) if self.current(models).is_none() => "Choose a model with /model first.".to_owned(),
                        Some(_) => "This model has no adjustable options.".to_owned(),
                    };
                    rows.push(Row::Said(message));
                }
            }
            Shows::Workflow => self.workflow_rows(models, &mut rows),
            Shows::FirstPermissions(_) => {
                rows.push(Row::Said("Your choice also sets the default for new conversations.".into()));
                rows.extend(modes(Choice::Mode));
            }
            Shows::Mode => {
                rows.push(heading());
                rows.extend(modes(Choice::Mode));
                rows.extend([Row::Heading(PLAN.to_owned()), Row::Choice(Choice::Plan)]);
            }
            Shows::Defaults { .. } => {
                self.option_rows(models, &mut rows);
                self.model_rows(models, &mut rows);
                rows.extend([heading(), Row::Choice(Choice::NoMode)]);
                rows.extend(modes(Choice::Mode));
            }
            Shows::RunOn { machines, placements, addable, on, .. } => {
                if !only_workspace(machines, *on, *addable) {
                    rows.push(Row::Heading("Run on".to_owned()));
                    rows.extend(machines.iter().map(|(machine, _)| Row::Choice(Choice::Machine(*machine))));
                    rows.extend(addable.map(|project| Row::Choice(Choice::Add(project))));
                }
                if !placements.is_empty() {
                    rows.push(Row::Heading("Workspace".to_owned()));
                    rows.extend(placements.iter().map(|choice| Row::Choice(Choice::Worktree(*choice))));
                }
            }
        }
        rows
    }

    fn option_rows(&self, models: &impl Models, rows: &mut Vec<Row>) {
        for option in self.offered(models) {
            rows.push(Row::Heading(option.label.clone()));
            rows.extend(option.values.iter().map(|value| Row::Choice(Choice::Value(option.id.clone(), value.clone()))));
        }
    }

    fn replacing_agent(&self) -> bool {
        self.agent.as_ref().is_some_and(|agent| !self.agents.contains(agent))
    }

    /// Even a single replacement needs a name when choosing it will switch accounts.
    fn show_agent(&self) -> bool {
        self.agents.len() > 1 || (self.replacing_agent() && !matches!(self.shows, Shows::Workflow))
    }

    /// The project's workflows, those starred first, or why there are none.
    fn workflow_rows(&self, models: &impl Models, rows: &mut Vec<Row>) {
        let workflows = match self.list(models, WORKFLOW_AGENT) {
            None => return rows.push(Row::Said("Asking for the project's workflows.".to_owned())),
            Some(ModelList::Unavailable { reason }) => return rows.push(Row::Said(reason)),
            Some(ModelList::Listed { models, .. }) => models,
        };
        if workflows.is_empty() {
            return rows.extend([NO_WORKFLOWS, MAKE_A_WORKFLOW].map(|said| Row::Said(said.to_owned())));
        }
        let query = fold_search_query(&self.typed);
        let (starred, others): (Vec<_>, Vec<_>) = workflows
            .into_iter()
            .filter(|workflow| found(&query, "", workflow))
            .partition(|workflow| self.favorite(models, WORKFLOW_AGENT, workflow));
        let choice = |workflow| Row::Choice(Choice::Model(WORKFLOW_AGENT.to_owned(), workflow));
        rows.extend(starred.into_iter().chain(others).map(choice));
        if rows.is_empty() {
            rows.push(Row::Said(NO_WORKFLOWS_FOUND.to_owned()));
        }
    }

    /// While something is typed, the models it finds, and of an agent with none to find only that it is still asked.
    fn model_rows(&self, models: &impl Models, rows: &mut Vec<Row>) {
        let query = fold_search_query(&self.typed);
        let mut favorites = Vec::new();
        let mut others = Vec::new();
        for agent in &self.agents {
            let name = self.names.get(agent).unwrap_or(agent);
            let mut listed = Vec::new();
            let said = match self.list(models, agent) {
                None => Some("Asking the agent which models it offers.".to_owned()),
                Some(ModelList::Listed { models: all, .. }) if !all.is_empty() => {
                    for model in all.into_iter().filter(|model| found(&query, name, model)) {
                        let target = if self.favorite(models, agent, &model) { &mut favorites } else { &mut listed };
                        target.push(Row::Choice(Choice::Model(agent.clone(), model)));
                    }
                    None
                }
                Some(_) if !query.is_empty() => None,
                Some(ModelList::Unavailable { reason }) => Some(reason),
                Some(ModelList::Listed { .. }) => Some("The agent lists none.".to_owned()),
            };
            // Most projects have no workflow, which is nothing to say to one who came to choose a model.
            let said = said.filter(|_| agent != WORKFLOW_AGENT || self.agent.as_deref() == Some(WORKFLOW_AGENT));
            if self.show_agent() && (said.is_some() || !listed.is_empty()) {
                others.push(Row::Agent(name.clone()));
            }
            others.extend(said.map(Row::Said));
            others.extend(listed);
        }
        if !favorites.is_empty() {
            rows.push(Row::Heading("Favorites".to_owned()));
            rows.extend(favorites);
        }
        if !others.is_empty() || self.choosing_defaults() {
            if self.choosing_defaults() || !rows.is_empty() {
                rows.push(Row::Heading("Model".to_owned()));
            }
            if self.choosing_defaults() {
                rows.push(Row::Choice(Choice::NoModel));
            }
            rows.extend(others);
        }
        if !query.is_empty() && rows.is_empty() {
            rows.push(Row::Said(NONE_FOUND.to_owned()));
        }
    }

    /// Top down, as [`Chooser::rows`] has them.
    pub fn choices(&self, models: &impl Models) -> Vec<Choice> {
        let rows = self.rows(models);
        rows.into_iter().filter_map(|row| if let Row::Choice(choice) = row { Some(choice) } else { None }).collect()
    }

    pub fn on_cursor(&self, choice: &Choice) -> bool {
        self.cursor.as_ref() == Some(choice)
    }

    /// Whether the choice is what the thread runs on now, or the project's default.
    pub fn chosen(&self, models: &impl Models, choice: &Choice) -> bool {
        match choice {
            Choice::Model(agent, model) => self.current(models).is_some_and(|(of, on)| of == *agent && on == model.id),
            // An option with no value chosen holds its default.
            Choice::Value(option, value) => match self.selection.options.get(option) {
                Some(chosen) => chosen.id == value.id,
                None => value.default,
            },
            Choice::Mode(mode) => match &self.shows {
                Shows::Defaults { own, .. } => *own == Some(*mode),
                _ => self.selection.mode == *mode,
            },
            Choice::Plan => self.selection.plan,
            Choice::NoModel => self.agent.is_none(),
            Choice::NoMode => matches!(self.shows, Shows::Defaults { own: None, .. }),
            Choice::Add(_) => false,
            Choice::Machine(machine) => matches!(self.shows, Shows::RunOn { on, .. } if on == *machine),
            Choice::Worktree(chosen) => {
                matches!(self.shows, Shows::RunOn { selected, .. } if selected == *chosen)
            }
        }
    }

    /// The choice's name, and what it does.
    pub fn named(&self, models: &impl Models, choice: &Choice) -> (String, String) {
        match choice {
            Choice::Model(agent, model) => {
                let mut name = model.name.clone();
                if self.favorite(models, agent, model) {
                    name = format!("★ {name}");
                    if self.show_agent() {
                        name.push_str(&format!(" · {}", self.names.get(agent).unwrap_or(agent)));
                    }
                }
                (name, model.description.clone())
            }
            Choice::Value(_, value) => (value.label.clone(), value.description.clone()),
            Choice::Mode(mode) => (mode_name(*mode).to_owned(), mode_description(*mode).to_owned()),
            Choice::Plan => (PLAN.to_owned(), PLAN_DESCRIPTION.to_owned()),
            Choice::NoModel => (UNSET.to_owned(), "Start on the agent and model last used.".to_owned()),
            Choice::NoMode => {
                let all = match self.shows {
                    Shows::Defaults { all, .. } => all,
                    _ => RuntimeMode::default(),
                };
                (UNSET.to_owned(), format!("Start in {}, as every project does.", mode_name(all)))
            }
            Choice::Machine(machine) => {
                let Shows::RunOn { machines, .. } = &self.shows else { return Default::default() };
                let name = machines.iter().find(|(listed, _)| listed == machine).map(|(_, name)| name.clone());
                (name.unwrap_or_default(), String::new())
            }
            Choice::Add(_) => {
                ("Add to another machine".to_owned(), "Clone the project there and set it up.".to_owned())
            }
            Choice::Worktree(placement) => {
                let what = match placement {
                    Placement::Folder => "Work in the folder as it is.",
                    Placement::Isolated => "Start from a copy that includes your local edits.",
                    Placement::Worktree => "Start on a new branch, in a worktree of its own.",
                };
                (placement.label().to_owned(), what.to_owned())
            }
        }
    }

    pub fn title(&self, models: &impl Models) -> String {
        match &self.shows {
            Shows::Model => "Model".to_owned(),
            Shows::Effort => match self.current(models) {
                Some((agent, id)) => {
                    let list = self.list(models, &agent);
                    let name = list.as_ref().and_then(|list| list.model(&id)).map_or(&id, |model| &model.name);
                    format!("Effort · {name}")
                }
                None => "Effort".to_owned(),
            },
            Shows::Mode => "Permissions".to_owned(),
            Shows::Workflow => "Workflow".to_owned(),
            Shows::FirstPermissions(name) => format!("Permissions · {name}"),
            Shows::Defaults { title, .. } => format!("New threads in {title}"),
            Shows::RunOn { machines, on, .. } if !machines.iter().any(|(machine, _)| machine == on) => {
                "Machine unavailable · Choose a checkout".to_owned()
            }
            Shows::RunOn { .. } => "Run context".to_owned(),
        }
    }

    /// The keys it takes.
    pub fn hints(&self, models: &impl Models) -> Vec<Hint> {
        let mut keys = if matches!(self.shows, Shows::Effort | Shows::Workflow) && self.cursor.is_none() {
            vec![Hint::own("esc", "back")]
        } else {
            KEYS.to_vec()
        };
        if let Some(Choice::Model(agent, model)) = &self.cursor {
            keys.insert(1, favorite_hint(self.favorite(models, agent, model)));
        }
        keys
    }
}
