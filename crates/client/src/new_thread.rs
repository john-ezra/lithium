//! What the user has chosen for a new thread before its first message is sent: where it starts, on which agent and
//! model, and whether in a worktree of its own. What is typed for it is its draft in [`crate::unsent::Unsent`]. What it
//! would start on is worked out from these choices, what its machine's daemon offers, and its project's defaults.

use crate::chooser::Facts;
use crate::daemons::DaemonOffer;
use crate::machine::Machine;
use lithium_protocol::{
    BranchList, DefaultModel, Defaults, NewWorktree, ProxyConnection, RememberedChoice, RuntimeMode, Selection,
    ThreadId, WORKFLOW_AGENT,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NewThread {
    /// Empty until a folder is chosen.
    pub folder: String,
    /// A handoff belongs in the project list under `folder`, even when the source runs in its own worktree.
    pub handoff: Option<Handoff>,
    /// Outranks every default.
    pub named: Option<String>,
    /// The agent and choice of the page left for this one, which rank below the project's own default.
    pub carried: Option<Carried>,
    pub choice: Option<Selection>,
    /// `None` until the user chooses: the mode of its machine's new threads.
    pub mode: Option<RuntimeMode>,
    pub plan: Option<bool>,
    /// The branch a new worktree starts from, where the user chose one.
    pub base: Option<String>,
    pub worktree: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub isolated: bool,
    /// The new worktree's branch as typed, which the daemon names where it is empty.
    pub branch: String,
}

/// The agent of the page left for a new thread, and what that page ran on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Carried {
    pub agent: String,
    pub selection: Option<Selection>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handoff {
    pub source: ThreadId,
    pub folder: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placement {
    Folder,
    Isolated,
    Worktree,
}

impl NewThread {
    pub fn placement(&self) -> Placement {
        if self.isolated {
            Placement::Isolated
        } else if self.worktree {
            Placement::Worktree
        } else {
            Placement::Folder
        }
    }

    pub fn working_folder(&self) -> &str {
        self.handoff.as_ref().map_or(&self.folder, |from| &from.folder)
    }

    /// Every new thread taken from another page or thread is made here. None takes a workflow with it, which the user
    /// chooses for one thread, in one project on one machine.
    pub fn with(named: Option<String>, carried: Option<Carried>, folder: String) -> Self {
        let named = named.filter(|agent| agent != WORKFLOW_AGENT);
        let carried = carried.filter(|carried| carried.agent != WORKFLOW_AGENT);
        Self { folder, named, carried, ..Self::default() }
    }

    pub fn named(agent: Option<String>, folder: String) -> Self {
        Self::with(agent, None, folder)
    }

    pub fn carried(agent: Option<String>, selection: Option<Selection>, folder: String) -> Self {
        Self::with(None, agent.map(|agent| Carried { agent, selection }), folder)
    }

    /// Another in `folder` on `machine`, as `page`, the page it is asked from, carries to it: `agent`, where that
    /// machine runs it or, `listed` false, has yet to say what it runs, and what the page runs on, where that is the
    /// same agent. Nothing else the page's own new thread chose goes with it.
    pub fn from_page(page: &impl Facts, agent: Option<String>, machine: Machine, folder: String, listed: bool) -> Self {
        let offered = |agent: &String| page.offered(machine).is_some_and(|offered| offered.runs(agent));
        let agent = agent.filter(|agent| machine == page.on() || !listed || offered(agent));
        let carried = page.selection().filter(|_| agent.is_some() && agent == page.agent());
        Self::carried(agent, carried, folder)
    }

    /// The agent the user named for it, or else the one carried from the page it was asked from.
    pub fn asked_agent(&self) -> Option<String> {
        self.named.clone().or_else(|| Some(self.carried.as_ref()?.agent.clone()))
    }

    /// The agent selection and its model come from the same account, even when the machine prefers a proxy.
    fn source(&self, offered: Option<&DaemonOffer>, defaults: &Defaults) -> Option<String> {
        let names = offered.map_or(&[][..], |offered| &offered.agent_names[..]);
        let known = |agent: &String| names.contains(agent);
        let runs = |agent: &String| offered.is_some_and(|offered| offered.runs(agent));
        let default = defaults.model.as_ref().map(|model| model.agent.clone());
        self.named
            .clone()
            .or_else(|| default.filter(known))
            .or_else(|| Some(self.carried.as_ref()?.agent.clone()).filter(runs))
            .or_else(|| offered?.last_agent.clone().filter(known))
            .or_else(|| names.first().cloned())
    }

    /// An account chosen for this thread or project takes precedence over the machine's preference.
    pub fn agent(&self, offered: Option<&DaemonOffer>, defaults: &Defaults) -> Option<String> {
        let source = self.source(offered, defaults)?;
        if self.named.is_some() || defaults.model.as_ref().is_some_and(|model| model.agent == source) {
            return Some(source);
        }
        let offered = offered?;
        Some(ProxyConnection::preferred_agent(&offered.proxies, &offered.accounts, source))
    }

    /// What it would run on; `None` where its agent does not take the user's choice.
    pub fn selection(&self, offered: Option<&DaemonOffer>, defaults: &Defaults) -> Option<Selection> {
        let agent = self.source(offered, defaults)?;
        let carried = self.carried.as_ref().filter(|carried| carried.agent == agent);
        let carried = carried.and_then(|carried| carried.selection.as_ref());
        let starts = starts_on(offered?, &agent, defaults, carried)?;
        let (mode, plan) = (self.mode.unwrap_or(starts.mode), self.plan.unwrap_or(starts.plan));
        let chosen = self.choice.clone().unwrap_or(starts);
        Some(Selection { mode, plan, ..chosen })
    }

    /// The branch a new worktree would start from, with `branches` its folder's. `None`, until the daemon has listed
    /// them, stands for the commit the folder is at.
    pub fn base(&self, branches: Option<&BranchList>) -> Option<String> {
        if let Some(base) = &self.base {
            return Some(base.clone());
        }
        let Some(BranchList::Listed { branches }) = branches else { return None };
        let found =
            branches.iter().find(|branch| branch.default).or_else(|| branches.iter().find(|branch| branch.current));
        found.map(|branch| branch.name.clone())
    }

    /// The worktree it would be made in, where it wants one, started from `base`, as [`Self::base`] says.
    pub fn worktree(&self, base: Option<String>) -> Option<NewWorktree> {
        if self.isolated {
            return Some(NewWorktree { current: true, ..NewWorktree::default() });
        }
        let branch = Some(self.branch.trim().to_owned()).filter(|branch| !branch.is_empty());
        self.worktree.then_some(NewWorktree { current: false, branch, base })
    }

    /// To `folder` on a machine whose daemon `runs` some agents, keeping what was chosen of those, but for a workflow,
    /// as [`Self::with`] says.
    pub(crate) fn moved(&mut self, folder: String, runs: impl Fn(&String) -> bool) {
        let runs = |agent: &String| agent != WORKFLOW_AGENT && runs(agent);
        self.handoff = None;
        self.named = self.named.take().filter(runs);
        self.choice = self.choice.take().filter(|_| self.named.is_some());
        self.carried = self.carried.take().filter(|carried| runs(&carried.agent));
        (self.folder, self.base) = (folder, None);
    }
}

/// What a new thread on `agent` starts on before the user chooses, with `carried` the choice of the page left for it;
/// `None` where the agent does not take the user's choice.
pub(crate) fn starts_on(
    offered: &DaemonOffer,
    agent: &str,
    defaults: &Defaults,
    carried: Option<&Selection>,
) -> Option<Selection> {
    if !offered.choosing.iter().any(|choosing| choosing == agent) {
        return None;
    }
    let own = defaults.model.as_ref().filter(|model| model.agent == agent);
    let own = own.map(|DefaultModel { model, options, .. }| Selection {
        model: Some(model.clone()),
        options: options.clone(),
        ..Selection::default()
    });
    let remembered = || offered.remembered.get(agent).map(RememberedChoice::selection);
    let started = own.or_else(|| carried.cloned()).or_else(remembered).unwrap_or_default();
    let plan = carried.is_some_and(|carried| carried.plan);
    Some(Selection { mode: defaults.mode.unwrap_or(offered.default_mode), plan, ..started })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lithium_protocol::{Account, Limits, OptionValue, ProxyReading, ProxyRouting};

    #[test]
    fn a_preferred_proxy_keeps_the_carried_model_and_effort_but_yields_to_an_explicit_login() {
        let direct = Account {
            id: "codex".into(),
            provider: "codex".into(),
            name: "Codex".into(),
            enabled: true,
            isolated: false,
            preferences: vec![],
            missing_programs: vec![],
            arguments: None,
            through: None,
            pooled: None,
            limits: Limits::NotYetKnown,
        };
        let proxy = ProxyConnection {
            id: "pool".into(),
            name: "Pool".into(),
            enabled: true,
            routing: ProxyRouting::Preferred,
            address: None,
            reading: ProxyReading::NotYetRead,
        };
        let pooled = Account { id: "shared".into(), through: Some(proxy.id.clone()), ..direct.clone() };
        let names = vec![direct.id.clone(), pooled.id.clone()];
        let offer = DaemonOffer {
            agent_names: names.clone(),
            choosing: names,
            accounts: vec![direct, pooled],
            proxies: vec![proxy],
            ..DaemonOffer::default()
        };
        let effort =
            OptionValue { id: "high".into(), label: "High".into(), description: String::new(), default: false };
        let selection = Selection {
            model: Some("model".into()),
            options: [("effort".into(), effort)].into(),
            ..Selection::default()
        };
        let mut new = NewThread::carried(Some("codex".into()), Some(selection.clone()), String::new());
        let mut defaults = Defaults::default();
        assert_eq!(new.agent(Some(&offer), &defaults).as_deref(), Some("shared"));
        assert_eq!(new.selection(Some(&offer), &defaults), Some(selection));

        new.named = Some("codex".into());
        assert_eq!(new.agent(Some(&offer), &defaults).as_deref(), Some("codex"));
        new.named = None;
        defaults.model =
            Some(DefaultModel { agent: "codex".into(), model: "project".into(), options: Default::default() });
        assert_eq!(new.agent(Some(&offer), &defaults).as_deref(), Some("codex"));
    }
}
