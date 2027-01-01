//! The agents the daemon can run, each by name: how each is made, the models it offers, the commands it takes, and
//! whether it writes text for the user.

use crate::accounts::{LaunchSetup, Provider, ProviderParts, StandardSpeed};
use crate::agent::{Agent, Asker, Commander, Constructor, Conversation, Lister, SignInCheck};
use crate::daemon::Daemon;
use crate::thread::{ListChange, ListSender, WeakListSender};
use crate::tools::Tools;
use crate::writer::{WriteFn, Writer};
use lithium_protocol::{Account, CommandList, ModelList, SignIn, WORKFLOW_AGENT};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock, RwLockReadGuard};
use tokio::sync::{Notify, broadcast};
use tokio::task::JoinSet;

const NOT_CHOSEN: &str = "Lithium cannot change the model or the permission mode of this agent yet.";

#[derive(Default)]
pub struct Agents {
    registry: RwLock<Registry>,
    /// Each by the name of its first account, in the order provided.
    providers: Vec<(String, Provider, LaunchSetup)>,
    tools: Tools,
    /// None means [`linear::ENDPOINT`](crate::linear::ENDPOINT).
    linear: Option<String>,
    models: Arc<Mutex<Models>>,
    /// Told as there may be models to ask for ahead: a client begins to follow the list, or some are forgotten.
    looking: Notify,
}

/// What the daemon knows of each agent's models, by the agent's name.
#[derive(Default)]
struct Models {
    /// Those listed before are held while the daemon runs, but for an agent whose provider learns them as it goes,
    /// which lists them anew each time.
    held: HashMap<String, ModelList>,
    /// Held while an agent is asked, so that every list waiting on the ask is answered with the one.
    asking: HashMap<String, Arc<tokio::sync::Mutex<()>>>,
    /// The agents asked since theirs were last forgotten, whatever they listed.
    asked: HashSet<String>,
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
    sign_in: Option<SignInCheck>,
    /// For an agent whose provider says when its commands change, the folders they changed in.
    changing: Option<broadcast::Receiver<PathBuf>>,
    /// Its provider learns the models it offers as it goes, so its list is not held.
    live: bool,
    /// Only the agents that are the user's accounts.
    launching: Option<LaunchSetup>,
    /// With the provider ID, which can differ from the agent's launch preset ID.
    writer: Option<(String, WriteFn)>,
}

impl Registry {
    fn active(&self, name: &str) -> Option<&RegisteredAgent> {
        self.agents.get(name).filter(|entry| entry.enabled())
    }

    fn enabled(&self) -> impl Iterator<Item = (&String, &RegisteredAgent)> {
        self.agents.iter().filter(|(_, entry)| entry.enabled())
    }

    fn runnable(&self) -> impl Iterator<Item = &String> {
        self.enabled().filter(|(_, entry)| entry.constructor.is_some()).map(|(name, _)| name)
    }
}

impl RegisteredAgent {
    fn enabled(&self) -> bool {
        self.launching.as_ref().is_none_or(LaunchSetup::enabled)
    }

    // The machine can require or release a proxy after this account is registered.
    fn pooled(&self) -> bool {
        self.launching.as_ref().is_some_and(LaunchSetup::runs_through)
    }

    fn listing(&self) -> (Option<Lister>, bool, Option<LaunchSetup>) {
        (self.lister.clone(), self.live, self.launching.clone())
    }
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

    /// By the provider `accounts`, this machine's or another's, give the agent.
    pub(crate) fn standard_speed(&self, accounts: &[Account], agent: &str) -> Option<StandardSpeed> {
        let account = accounts.iter().find(|account| account.id == agent)?;
        self.providers().find(|(kind, ..)| *kind == account.provider)?.1.standard_speed.clone()
    }

    pub(crate) fn add(&self, id: &str, kind: &str, launching: LaunchSetup) {
        let Some((_, provider, _)) = self.providers.iter().find(|(named, ..)| named == kind) else { return };
        let ProviderParts { constructor, lister, commander, asker, sign_in, changed, live, writer } =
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
                sign_in: sign_in.filter(|_| launching.has_login()),
                changing: changed,
                live,
                launching: Some(launching),
                writer: writer.map(|write| (kind.to_owned(), write)),
            },
        );
    }

    /// Not one of the agents a start that names none falls back on.
    pub(crate) fn run_workflows(&self, constructor: Constructor, lister: Lister) {
        let entry =
            RegisteredAgent { constructor: Some(constructor), lister: Some(lister), live: true, ..Default::default() };
        let mut registry = self.registry.write().expect("the agents are consistent");
        registry.agents.insert(WORKFLOW_AGENT.to_owned(), entry);
    }

    pub(crate) fn remove(&self, id: &str) {
        let mut registry = self.registry.write().expect("the agents are consistent");
        if let Some(entry) = registry.agents.remove(id)
            && let Some(launching) = entry.launching
            && let Some(name) = Account::label_from_id(id)
        {
            launching.remove(name);
        }
    }

    /// Tells the list of each change in the commands of an agent added since this was last called, until the daemon
    /// has gone.
    pub(crate) fn follow_commands(&self, list: &ListSender) {
        let mut registry = self.registry.write().expect("the agents are consistent");
        for (agent, entry) in &mut registry.agents {
            if let (Some(changed), Some(commander)) = (entry.changing.take(), &entry.commander) {
                tokio::spawn(tell_commands(
                    agent.clone(),
                    commander.clone(),
                    entry.launching.clone(),
                    changed,
                    list.downgrade(),
                ));
            }
        }
    }

    pub(crate) fn constructor(&self, name: &str) -> Option<Constructor> {
        self.read().active(name)?.constructor.clone()
    }

    /// Fails, as [`Self::none_named`] says why, unless `name` may take work.
    pub(crate) fn require(&self, name: &str) -> Result<(), String> {
        self.constructor(name).map(drop).ok_or_else(|| self.none_named(name))
    }

    /// A disabled provider still owns its history. A removed, permanently identified entry leaves readable history.
    pub(crate) fn recognizes(&self, name: &str) -> bool {
        self.read().agents.get(name).is_some_and(|entry| entry.constructor.is_some())
            || Account::label_from_id(name).is_some()
    }

    /// Take the constructor and its launch setup together, before the entry can be removed.
    pub(crate) fn restore(&self, name: &str) -> Option<(Constructor, LaunchSetup, bool)> {
        let registry = self.read();
        let entry = registry.agents.get(name)?;
        Some((entry.constructor.clone()?, entry.launching.clone().unwrap_or_default(), entry.lister.is_some()))
    }

    pub(crate) fn launching(&self, name: &str) -> Option<LaunchSetup> {
        self.read().agents.get(name)?.launching.clone()
    }

    pub(crate) fn askers(&self) -> Vec<(String, Asker)> {
        self.read()
            .enabled()
            .filter(|(_, entry)| !entry.pooled())
            .filter_map(|(name, entry)| entry.asker.clone().map(|asker| (name.clone(), asker)))
            .collect()
    }

    pub(crate) async fn sign_in(&self, name: &str) -> SignIn {
        let check = self
            .read()
            .active(name)
            .and_then(|entry| Some((entry.sign_in.clone()?, entry.launching.as_ref()?.generation())));
        let Some((check, since)) = check else { return SignIn::Unavailable };
        let account = check().await;
        if since.current() { account } else { SignIn::Unavailable }
    }

    pub(crate) fn chooses(&self, name: &str) -> bool {
        self.read().agents.get(name).is_some_and(|entry| entry.lister.is_some())
    }

    /// Those that take the user's choice of what they run on.
    pub(crate) fn choosing(&self) -> Vec<String> {
        self.read().enabled().filter(|(_, entry)| entry.lister.is_some()).map(|(name, _)| name.clone()).collect()
    }

    pub(crate) fn first(&self) -> Option<String> {
        let registry = self.read();
        if self.providers.is_empty() {
            return registry.first.clone();
        }
        self.providers().find(|(_, _, setup)| setup.enabled()).map(|(kind, ..)| kind.to_owned())
    }

    /// Why a start naming `agent` starts nothing.
    pub(crate) fn none_named(&self, agent: &str) -> String {
        let registry = self.read();
        if let Some(entry) = registry.agents.get(agent).filter(|entry| !entry.enabled()) {
            let connection = entry.launching.as_ref().and_then(LaunchSetup::not_offered);
            return connection
                .unwrap_or_else(|| format!("Open Providers in the machine’s settings to check \"{agent}\"."));
        }
        if let Some(name) = Account::label_from_id(agent) {
            return format!("The {name} was removed. Choose another agent.");
        }
        let known: Vec<&str> = registry.runnable().map(String::as_str).collect();
        format!("this daemon has no agent named \"{agent}\"; it has {}", known.join(", "))
    }

    pub(crate) fn writes(&self, name: &str) -> bool {
        self.read().active(name).is_some_and(|entry| entry.writer.is_some())
    }

    pub(crate) fn writers(&self) -> Vec<String> {
        self.read().enabled().filter(|(_, entry)| entry.writer.is_some()).map(|(name, _)| name.clone()).collect()
    }

    pub(crate) fn writer(&self, conversation: &str, chosen: Option<lithium_protocol::Writer>) -> Writer {
        let agent = chosen.as_ref().map_or(conversation, |writer| writer.agent.as_str());
        let registry = self.read();
        let entry = registry.active(agent);
        let writer = entry.and_then(|entry| entry.writer.as_ref());
        let automatic = chosen.is_none();
        let chosen = chosen.unwrap_or_else(|| {
            let provider = writer.map_or(conversation, |(provider, _)| provider.as_str());
            lithium_protocol::Writer::for_provider(provider, conversation)
        });
        Writer::new(chosen, automatic, writer.map(|(_, write)| write.clone()))
            .for_provider(entry.and_then(|entry| entry.launching.clone()))
    }

    pub(crate) fn models(&self, agent: String) -> impl Future<Output = ModelList> + Send + 'static + use<> {
        let (lister, live, launching) = self.read().active(&agent).map(RegisteredAgent::listing).unwrap_or_default();
        held_or_listed(agent, lister, live, launching, Arc::clone(&self.models))
    }

    /// Has [`list_ahead`] look for models to ask for.
    pub(crate) fn look(&self) {
        self.looking.notify_one();
    }

    /// Those that take the user's choice and were not asked for their models since they were last forgotten. Takes
    /// those it returns as asked now.
    fn unasked(&self) -> Vec<String> {
        let choosing = self.choosing();
        let mut models = self.models.lock().expect("the models are consistent");
        choosing.into_iter().filter(|agent| models.asked.insert(agent.clone())).collect()
    }

    pub(crate) fn held_models(&self, agent: &str) -> Option<ModelList> {
        self.models.lock().expect("the models are consistent").held.get(agent).cloned()
    }

    /// A provider may report a dated id for an alias, as Claude does for `haiku`. The model listed under the alias is
    /// meant, but never the default, which names no model of its own.
    pub(crate) fn reported_model(&self, agent: &str, id: String) -> String {
        let models = self.models.lock().expect("the models are consistent");
        models.held.get(agent).and_then(|listed| listed.model(&id)).map_or(id, |model| model.id.clone())
    }

    /// A different launch configuration can change which models are available.
    pub(crate) fn forget_models(&self, agent: &str) {
        let setup = self.launching(agent);
        let mut models = self.models.lock().expect("the models are consistent");
        if let Some(setup) = setup {
            setup.invalidate();
        }
        models.held.remove(agent);
        models.asked.remove(agent);
        self.look();
    }

    pub(crate) fn commands(&self, agent: &str, folder: &str) -> impl Future<Output = CommandList> + Send + 'static {
        let commander = self.read().active(agent).and_then(|entry| entry.commander.clone());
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

    /// The built-in test agent is available by explicit request only. Never default to it when every provider is off.
    pub(crate) fn offered(&self) -> Vec<String> {
        let mut names = self.names();
        names.retain(|name| name != WORKFLOW_AGENT);
        if !self.providers.is_empty() {
            let registry = self.read();
            names.retain(|name| registry.agents.get(name).is_some_and(|entry| entry.launching.is_some()));
        }
        names
    }

    /// The first enabled provider, then the others by name.
    pub(crate) fn names(&self) -> Vec<String> {
        let first = self.first();
        let registry = self.read();
        let others = registry.runnable().filter(|name| first.as_ref() != Some(*name));
        first.iter().chain(others).cloned().collect()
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
    launching: Option<LaunchSetup>,
    models: Arc<Mutex<Models>>,
) -> ModelList {
    let Some(lister) = lister else { return ModelList::Unavailable { reason: NOT_CHOSEN.to_owned() } };
    // A picker opened while the agent is asked ahead waits for that ask, and starts no program of its own.
    let asking = Arc::clone(models.lock().expect("the models are consistent").asking.entry(agent.clone()).or_default());
    let _asking = asking.lock_owned().await;
    // A delegation can hold this future until the child reports its model much later.
    let since = launching.as_ref().map(LaunchSetup::generation);
    if launching.is_some_and(|setup| !setup.enabled()) {
        return ModelList::Unavailable { reason: "The provider is no longer available.".to_owned() };
    }
    let held = {
        let mut models = models.lock().expect("the models are consistent");
        models.asked.insert(agent.clone());
        models.held.get(&agent).cloned().filter(|_| !live)
    };
    if let Some(held) = held {
        return held;
    }
    let listed = lister().await;
    let mut models = models.lock().expect("the models are consistent");
    // A listing started under the old login can finish after the refresh.
    if since.is_some_and(|since| !since.current()) {
        return models.held.get(&agent).cloned().unwrap_or_else(|| ModelList::Unavailable {
            reason: "The provider changed. Ask for models again.".to_owned(),
        });
    }
    if let ModelList::Listed { .. } = &listed {
        models.held.insert(agent, listed.clone());
    }
    listed
}

/// Asks each agent for its models ahead of any picker, which shows an agent's models only once they are listed, and
/// would otherwise open to wait on a program started to list them. Only while a client follows the daemon's list, and
/// once for each time an agent's are forgotten: one that then lists none is asked again as a picker opens.
pub(crate) async fn list_ahead(daemon: Arc<Daemon>) {
    // Dropped with the future, which stops what is being asked.
    let mut asking = JoinSet::new();
    loop {
        let looking = daemon.agents().looking.notified();
        while asking.try_join_next().is_some() {}
        if daemon.followed() {
            for agent in daemon.agents().unasked() {
                asking.spawn(daemon.agents().models(agent));
            }
        }
        looking.await;
    }
}

/// Ends once the daemon has gone. A folder whose path is not UTF-8 has no client to tell.
async fn tell_commands(
    agent: String,
    commander: Commander,
    launching: Option<LaunchSetup>,
    mut changed: broadcast::Receiver<PathBuf>,
    list: WeakListSender,
) {
    loop {
        let folder = match changed.recv().await {
            Ok(folder) => folder,
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => return,
        };
        if launching.as_ref().is_some_and(|setup| !setup.enabled()) {
            continue;
        }
        let Some(named) = folder.to_str().map(str::to_owned) else { continue };
        let commands = commander(&folder).await;
        let Some(list) = list.upgrade() else { return };
        list.send(ListChange::Commands(agent.clone(), named, commands));
    }
}
