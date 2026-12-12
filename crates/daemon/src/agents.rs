//! The agents the daemon can run, each by name: how each is made, the models it offers, the commands it takes, and
//! whether it writes text for the user.

use crate::accounts::{LaunchSetup, Provider, ProviderParts};
use crate::agent::{Agent, Asker, Commander, Constructor, Conversation, ListFuture, Lister};
use crate::thread::{ListChange, ListSender, WeakListSender};
use crate::tools::Tools;
use crate::writer::{WriteFn, Writer};
use lithium_protocol::{CommandList, Model, ModelList};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock, RwLockReadGuard};
use tokio::sync::broadcast;

const NOT_CHOSEN: &str = "Lithium cannot change the model or the permission mode of this agent yet.";

#[derive(Default)]
pub struct Agents {
    registry: RwLock<Registry>,
    /// Each by the name of its first account, in the order provided.
    providers: Vec<(String, Provider, LaunchSetup)>,
    tools: Tools,
    /// None means [`linear::ENDPOINT`](crate::linear::ENDPOINT).
    linear: Option<String>,
    /// Those listed before are held while the daemon runs, but for an agent whose provider learns them as it goes,
    /// which lists them anew each time.
    models: Arc<Mutex<HashMap<String, ModelList>>>,
}

#[derive(Default)]
struct Registry {
    agents: BTreeMap<String, RegisteredAgent>,
    /// Starts a thread whose start names no agent.
    first: Option<String>,
}

#[derive(Default)]
struct RegisteredAgent {
    constructor: Option<Constructor>,
    /// Only the agents that take the user's choice of what they run on.
    lister: Option<Lister>,
    commander: Option<Commander>,
    /// Only the accounts whose provider can be asked outside any turn.
    asker: Option<Asker>,
    /// For an agent whose provider says when its commands change, the folders they changed in.
    changing: Option<broadcast::Receiver<PathBuf>>,
    /// Its provider learns the models it offers as it goes, so its list is not held.
    live: bool,
    /// Only the agents that are the user's accounts.
    launching: Option<LaunchSetup>,
    /// With its provider's name.
    writer: Option<(String, WriteFn)>,
}

impl Agents {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn tools(&self) -> Tools {
        self.tools.clone()
    }

    fn entry_mut(&mut self, name: String) -> &mut RegisteredAgent {
        self.registry.get_mut().expect("the agents are consistent").agents.entry(name).or_default()
    }

    pub fn register(
        mut self,
        name: impl Into<String>,
        constructor: impl Fn(&Path, Conversation) -> Box<dyn Agent> + Send + Sync + 'static,
    ) -> Self {
        let name = name.into();
        let registry = self.registry.get_mut().expect("the agents are consistent");
        registry.first.get_or_insert_with(|| name.clone());
        registry.agents.entry(name).or_default().constructor = Some(Arc::new(constructor));
        self
    }

    pub fn register_choosing(
        mut self,
        name: impl Into<String>,
        constructor: impl Fn(&Path, Conversation) -> Box<dyn Agent> + Send + Sync + 'static,
        lister: Lister,
    ) -> Self {
        let name = name.into();
        self.entry_mut(name.clone()).lister = Some(lister);
        self.register(name, constructor)
    }

    pub fn listing_commands(mut self, name: impl Into<String>, commander: Commander) -> Self {
        self.entry_mut(name.into()).commander = Some(commander);
        self
    }

    /// The first account is registered now as `kind`; every other comes from the daemon's file of accounts.
    pub fn provide(mut self, kind: impl Into<String>, provider: Provider) -> Self {
        let (kind, launching) = (kind.into(), LaunchSetup::default());
        self.providers.push((kind.clone(), provider, launching.clone()));
        self.add(&kind, &kind, launching);
        self
    }

    pub(crate) fn providers(&self) -> impl Iterator<Item = (&str, &Provider, &LaunchSetup)> {
        self.providers.iter().map(|(kind, provider, launching)| (kind.as_str(), provider, launching))
    }

    pub(crate) fn add(&self, id: &str, kind: &str, launching: LaunchSetup) {
        let Some((_, provider, _)) = self.providers.iter().find(|(named, ..)| named == kind) else { return };
        let ProviderParts { constructor, lister, commander, asker, changed, live, writer } =
            (provider.agent)(launching.clone());
        let mut registry = self.registry.write().expect("the agents are consistent");
        registry.first.get_or_insert_with(|| id.to_owned());
        registry.agents.insert(
            id.to_owned(),
            RegisteredAgent {
                constructor: Some(constructor),
                lister: Some(lister),
                commander: Some(commander),
                asker,
                changing: changed,
                live,
                launching: Some(launching),
                writer: writer.map(|write| (provider.name.clone(), write)),
            },
        );
    }

    pub(crate) fn remove(&self, id: &str) {
        self.registry.write().expect("the agents are consistent").agents.remove(id);
    }

    /// Tells the list of each change in the commands of an agent added since this was last called, until the daemon
    /// has gone.
    pub(crate) fn follow_commands(&self, list: &ListSender) {
        let mut registry = self.registry.write().expect("the agents are consistent");
        for (agent, entry) in &mut registry.agents {
            if let (Some(changed), Some(commander)) = (entry.changing.take(), entry.commander.clone()) {
                tokio::spawn(tell_commands(agent.clone(), commander, changed, list.downgrade()));
            }
        }
    }

    pub(crate) fn constructor(&self, name: &str) -> Option<Constructor> {
        self.read().agents.get(name)?.constructor.clone()
    }

    pub(crate) fn launching(&self, name: &str) -> LaunchSetup {
        self.read().agents.get(name).and_then(|entry| entry.launching.clone()).unwrap_or_default()
    }

    pub(crate) fn askers(&self) -> Vec<(String, Asker)> {
        self.read().agents.iter().filter_map(|(name, entry)| Some((name.clone(), entry.asker.clone()?))).collect()
    }

    pub(crate) fn chooses(&self, name: &str) -> bool {
        self.read().agents.get(name).is_some_and(|entry| entry.lister.is_some())
    }

    /// Those that take the user's choice of what they run on.
    pub(crate) fn choosing(&self) -> Vec<String> {
        self.read().agents.iter().filter(|(_, entry)| entry.lister.is_some()).map(|(name, _)| name.clone()).collect()
    }

    pub(crate) fn first(&self) -> Option<String> {
        self.read().first.clone()
    }

    /// Why a start naming `agent` starts nothing.
    pub(crate) fn none_named(&self, agent: &str) -> String {
        let registry = self.read();
        let known: Vec<&str> = registry
            .agents
            .iter()
            .filter(|(_, entry)| entry.constructor.is_some())
            .map(|(name, _)| name.as_str())
            .collect();
        format!("this daemon has no agent named \"{agent}\"; it has {}", known.join(", "))
    }

    pub(crate) fn writes(&self, name: &str) -> bool {
        self.read().agents.get(name).is_some_and(|entry| entry.writer.is_some())
    }

    pub(crate) fn writers(&self) -> Vec<String> {
        self.read().agents.iter().filter(|(_, entry)| entry.writer.is_some()).map(|(name, _)| name.clone()).collect()
    }

    /// Writes as `chosen` says, with the models its agent offers.
    pub(crate) fn writer(&self, chosen: lithium_protocol::Writer) -> Writer {
        let (provider, write, lister, live) = {
            let registry = self.read();
            let entry = registry.agents.get(&chosen.agent);
            let (provider, write) = entry.and_then(|entry| entry.writer.clone()).unzip();
            let lister = entry.and_then(|entry| entry.lister.clone());
            let live = entry.is_some_and(|entry| entry.live);
            (provider, write, lister, live)
        };
        let (agent, models) = (chosen.agent.clone(), Arc::clone(&self.models));
        let listing = Arc::new(move || -> ListFuture {
            Box::pin(held_or_listed(agent.clone(), lister.clone(), live, Arc::clone(&models)))
        });
        Writer::new(chosen.clone(), provider.unwrap_or(chosen.agent), write, listing)
    }

    pub(crate) fn models(&self, agent: String) -> impl Future<Output = ModelList> + Send + 'static + use<> {
        let (lister, live) = {
            let registry = self.read();
            let entry = registry.agents.get(&agent);
            (entry.and_then(|entry| entry.lister.clone()), entry.is_some_and(|entry| entry.live))
        };
        held_or_listed(agent, lister, live, Arc::clone(&self.models))
    }

    pub(crate) fn held_models(&self, agent: &str) -> Option<Vec<Model>> {
        match self.models.lock().expect("the models are consistent").get(agent) {
            Some(ModelList::Listed { models, .. }) => Some(models.clone()),
            _ => None,
        }
    }

    /// A provider may report a dated id for an alias, as Claude does for `haiku`. The model listed under the alias is
    /// meant, but never the default, which names no model of its own.
    pub(crate) fn reported_model(&self, agent: &str, id: String) -> String {
        let models = self.models.lock().expect("the models are consistent");
        models.get(agent).and_then(|listed| listed.model(&id)).map_or(id, |model| model.id.clone())
    }

    /// As after the agent's account changes, which may sign it in to another account of the provider's.
    pub(crate) fn forget_models(&self, agent: &str) {
        self.models.lock().expect("the models are consistent").remove(agent);
    }

    pub(crate) fn commands(&self, agent: &str, folder: &str) -> impl Future<Output = CommandList> + Send + 'static {
        let commander = self.read().agents.get(agent).and_then(|entry| entry.commander.clone());
        let folder = PathBuf::from(folder);
        async move {
            match commander {
                Some(commander) if folder.is_absolute() => commander(&folder).await,
                _ => CommandList::Listed { commands: Vec::new(), skills: Vec::new() },
            }
        }
    }

    pub(crate) fn linear_endpoint(&self) -> Option<&str> {
        self.linear.as_deref()
    }

    pub fn telling_commands(mut self, name: impl Into<String>, changed: broadcast::Receiver<PathBuf>) -> Self {
        self.entry_mut(name.into()).changing = Some(changed);
        self
    }

    pub fn reaching_linear_at(mut self, endpoint: impl Into<String>) -> Self {
        self.linear = Some(endpoint.into());
        self
    }

    pub fn listing_live(mut self, name: impl Into<String>) -> Self {
        self.entry_mut(name.into()).live = true;
        self
    }

    pub fn writing(mut self, name: impl Into<String>, write: WriteFn) -> Self {
        let name = name.into();
        let entry = self.entry_mut(name.clone());
        entry.writer = Some((name, write));
        self
    }

    /// The first registered, then the others by name.
    pub(crate) fn names(&self) -> Vec<String> {
        let registry = self.read();
        let others = registry
            .agents
            .iter()
            .filter(|(name, entry)| entry.constructor.is_some() && registry.first.as_ref() != Some(*name))
            .map(|(name, _)| name);
        registry.first.iter().chain(others).cloned().collect()
    }

    fn read(&self) -> RwLockReadGuard<'_, Registry> {
        // Nothing panics while the lock is held, so it is never poisoned.
        self.registry.read().expect("the agents are consistent")
    }
}

async fn held_or_listed(
    agent: String,
    lister: Option<Lister>,
    live: bool,
    models: Arc<Mutex<HashMap<String, ModelList>>>,
) -> ModelList {
    let Some(lister) = lister else { return ModelList::Unavailable { reason: NOT_CHOSEN.to_owned() } };
    let held = models.lock().expect("the models are consistent").get(&agent).cloned().filter(|_| !live);
    if let Some(held) = held {
        return held;
    }
    let listed = lister().await;
    if let ModelList::Listed { .. } = &listed {
        models.lock().expect("the models are consistent").insert(agent, listed.clone());
    }
    listed
}

/// Ends once the daemon has gone. A folder whose path is not UTF-8 has no client to tell.
async fn tell_commands(
    agent: String,
    commander: Commander,
    mut changed: broadcast::Receiver<PathBuf>,
    list: WeakListSender,
) {
    loop {
        let folder = match changed.recv().await {
            Ok(folder) => folder,
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => return,
        };
        let Some(named) = folder.to_str().map(str::to_owned) else { continue };
        let commands = commander(&folder).await;
        let Some(list) = list.upgrade() else { return };
        list.send(ListChange::Commands(agent.clone(), named, commands));
    }
}
