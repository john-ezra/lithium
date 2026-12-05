//! The agents the daemon can run, each by name: how each is made, the models it offers, the commands it takes, and
//! whether it writes text for the user.

use crate::accounts::{LaunchSetup, Provider, ProviderParts};
use crate::agent::{Agent, Asker, Commander, Constructor, Conversation, ListFuture, Lister};
use crate::thread::{ListChange, ListSender};
use crate::tools::Tools;
use crate::writer::{WriteFn, Writer};
use lithium_protocol::{CommandList, Model, ModelList};
use std::collections::{BTreeMap, BTreeSet, HashMap};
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
    constructors: BTreeMap<String, Constructor>,
    /// Only the agents that take the user's choice of what they run on.
    listers: BTreeMap<String, Lister>,
    commanders: BTreeMap<String, Commander>,
    /// Only the accounts whose provider can be asked outside any turn.
    askers: BTreeMap<String, Asker>,
    /// For each agent whose provider says when its commands change, the folders they changed in.
    changing: BTreeMap<String, broadcast::Receiver<PathBuf>>,
    /// Their providers learn the models they offer as they go, so their lists are not held.
    live: BTreeSet<String>,
    /// Only the agents that are the user's accounts.
    launchings: BTreeMap<String, LaunchSetup>,
    /// Each with its provider's name.
    writers: BTreeMap<String, (String, WriteFn)>,
    /// Starts a thread whose start names no agent.
    first: Option<String>,
}

impl Agents {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn tools(&self) -> Tools {
        self.tools.clone()
    }

    pub fn register(
        mut self,
        name: impl Into<String>,
        constructor: impl Fn(&Path, Conversation) -> Box<dyn Agent> + Send + Sync + 'static,
    ) -> Self {
        let name = name.into();
        let registry = self.registry.get_mut().expect("the agents are consistent");
        registry.first.get_or_insert_with(|| name.clone());
        registry.constructors.insert(name, Arc::new(constructor));
        self
    }

    pub fn register_choosing(
        mut self,
        name: impl Into<String>,
        constructor: impl Fn(&Path, Conversation) -> Box<dyn Agent> + Send + Sync + 'static,
        lister: Lister,
    ) -> Self {
        let name = name.into();
        self.registry.get_mut().expect("the agents are consistent").listers.insert(name.clone(), lister);
        self.register(name, constructor)
    }

    pub fn listing_commands(mut self, name: impl Into<String>, commander: Commander) -> Self {
        self.registry.get_mut().expect("the agents are consistent").commanders.insert(name.into(), commander);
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
        registry.launchings.insert(id.to_owned(), launching);
        registry.first.get_or_insert_with(|| id.to_owned());
        registry.constructors.insert(id.to_owned(), constructor);
        registry.listers.insert(id.to_owned(), lister);
        registry.commanders.insert(id.to_owned(), commander);
        if let Some(asker) = asker {
            registry.askers.insert(id.to_owned(), asker);
        }
        if let Some(changed) = changed {
            registry.changing.insert(id.to_owned(), changed);
        }
        if live {
            registry.live.insert(id.to_owned());
        }
        if let Some(writer) = writer {
            registry.writers.insert(id.to_owned(), (provider.name.clone(), writer));
        }
    }

    pub(crate) fn remove(&self, id: &str) {
        let mut registry = self.registry.write().expect("the agents are consistent");
        registry.constructors.remove(id);
        registry.listers.remove(id);
        registry.commanders.remove(id);
        registry.askers.remove(id);
        registry.changing.remove(id);
        registry.live.remove(id);
        registry.launchings.remove(id);
        registry.writers.remove(id);
    }

    /// Tells the list of each change in the commands of an agent added since this was last called, until the daemon
    /// has gone.
    pub(crate) fn follow_commands(&self, list: &ListSender) {
        let mut registry = self.registry.write().expect("the agents are consistent");
        let changing = std::mem::take(&mut registry.changing);
        let commander = |agent: &String| registry.commanders.get(agent).cloned();
        for (agent, changed) in changing {
            if let Some(commander) = commander(&agent) {
                tokio::spawn(tell_commands(agent, commander, changed, list.downgrade()));
            }
        }
    }

    fn live(&self, name: &str) -> bool {
        self.read().live.contains(name)
    }

    pub(crate) fn constructor(&self, name: &str) -> Option<Constructor> {
        self.read().constructors.get(name).cloned()
    }

    pub(crate) fn launching(&self, name: &str) -> LaunchSetup {
        self.read().launchings.get(name).cloned().unwrap_or_default()
    }

    fn lister(&self, name: &str) -> Option<Lister> {
        self.read().listers.get(name).cloned()
    }

    pub(crate) fn askers(&self) -> Vec<(String, Asker)> {
        self.read().askers.iter().map(|(name, asker)| (name.clone(), asker.clone())).collect()
    }

    fn commander(&self, name: &str) -> Option<Commander> {
        self.read().commanders.get(name).cloned()
    }

    pub(crate) fn chooses(&self, name: &str) -> bool {
        self.read().listers.contains_key(name)
    }

    /// Those that take the user's choice of what they run on.
    pub(crate) fn choosing(&self) -> Vec<String> {
        self.read().listers.keys().cloned().collect()
    }

    pub(crate) fn first(&self) -> Option<String> {
        self.read().first.clone()
    }

    /// Why a start naming `agent` starts nothing.
    pub(crate) fn none_named(&self, agent: &str) -> String {
        let known: Vec<String> = self.read().constructors.keys().cloned().collect();
        format!("this daemon has no agent named \"{agent}\"; it has {}", known.join(", "))
    }

    fn write(&self, name: &str) -> Option<(String, WriteFn)> {
        self.read().writers.get(name).cloned()
    }

    pub(crate) fn writes(&self, name: &str) -> bool {
        self.read().writers.contains_key(name)
    }

    pub(crate) fn writers(&self) -> Vec<String> {
        self.read().writers.keys().cloned().collect()
    }

    /// Writes as `chosen` says, with the models its agent offers.
    pub(crate) fn writer(&self, chosen: lithium_protocol::Writer) -> Writer {
        let (provider, write) = self.write(&chosen.agent).unzip();
        let (lister, models) = (self.lister(&chosen.agent), Arc::clone(&self.models));
        let (agent, live) = (chosen.agent.clone(), self.live(&chosen.agent));
        let listing = Arc::new(move || -> ListFuture {
            Box::pin(held_or_listed(agent.clone(), lister.clone(), live, Arc::clone(&models)))
        });
        Writer::new(chosen.clone(), provider.unwrap_or(chosen.agent), write, listing)
    }

    pub(crate) fn models(&self, agent: String) -> impl Future<Output = ModelList> + Send + 'static + use<> {
        let (lister, live) = (self.lister(&agent), self.live(&agent));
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
        let commander = self.commander(agent);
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
        self.registry.get_mut().expect("the agents are consistent").changing.insert(name.into(), changed);
        self
    }

    pub fn reaching_linear_at(mut self, endpoint: impl Into<String>) -> Self {
        self.linear = Some(endpoint.into());
        self
    }

    pub fn listing_live(mut self, name: impl Into<String>) -> Self {
        self.registry.get_mut().expect("the agents are consistent").live.insert(name.into());
        self
    }

    pub fn writing(mut self, name: impl Into<String>, write: WriteFn) -> Self {
        let name = name.into();
        self.registry.get_mut().expect("the agents are consistent").writers.insert(name.clone(), (name, write));
        self
    }

    /// The first registered, then the others by name.
    pub(crate) fn names(&self) -> Vec<String> {
        let registry = self.read();
        let others = registry.constructors.keys().filter(|name| registry.first.as_ref() != Some(*name));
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
    list: broadcast::WeakSender<ListChange>,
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
        let _ = list.send(ListChange::Commands(agent.clone(), named, commands));
    }
}
