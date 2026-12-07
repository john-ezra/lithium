//! A provider's first account is named as the provider is and is there whether or not the file is, so that every thread
//! kept before there were accounts runs on it; it is never removed. The values of an account's variables and its API
//! key are kept in `accounts.json` and nowhere else: never in the log, a thread, or anything a client is sent.

use crate::account::Account;
use crate::agent::{Agent, Asker, Commander, Constructor, Lister};
use crate::agents::Agents;
use crate::limits::LimitsPoller;
use crate::remembered::Remembered;
use crate::store::replace;
use crate::thread::{ListChange, ListSender};
use crate::writer::WriteFn;
use lithium_protocol::{AccountChange, Limits, SignIn};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::broadcast;

/// A daemon refuses a file of another version, which it would misread.
const VERSION: u32 = 1;

const LONGEST_ID: usize = 64;

/// Their values name a folder, whose leading `~` is read as the home folder, since the program they are handed to reads
/// no `~` itself.
const FOLDERS: &[&str] = &["CODEX_HOME", "CLAUDE_CONFIG_DIR"];

const HIDDEN: &str = "[hidden]";

/// A shorter value is not hidden: it could not be told from ordinary words.
const HIDDEN_FROM: usize = 8;

pub struct Provider {
    /// Also the first account's name, until the user renames it.
    pub name: String,
    pub hears_limits: bool,
    pub takes_arguments: bool,
    pub takes_key: bool,
    pub agent: Arc<dyn Fn(LaunchSetup) -> ProviderParts + Send + Sync>,
}

pub struct ProviderParts {
    pub constructor: Constructor,
    pub lister: Lister,
    pub commander: Commander,
    pub asker: Option<Asker>,
    /// The folders in which the provider says the commands it offers have changed.
    pub changed: Option<broadcast::Receiver<PathBuf>>,
    /// Its provider learns the models it offers as it goes, so they are listed anew each time.
    pub live: bool,
    pub writer: Option<WriteFn>,
}

/// Read as each program starts, so that a change applies to the programs started after it.
#[derive(Clone, Default)]
pub struct LaunchSetup(Arc<Mutex<Setup>>);

impl LaunchSetup {
    pub fn now(&self) -> Setup {
        self.lock().clone()
    }

    fn set(&self, setup: Setup) {
        *self.lock() = setup;
    }

    #[cfg(test)]
    pub(crate) fn of(setup: Setup) -> Self {
        Self(Arc::new(Mutex::new(setup)))
    }

    fn lock(&self) -> MutexGuard<'_, Setup> {
        // Nothing panics while the lock is held, so it is never poisoned.
        self.0.lock().expect("an account's setup is consistent")
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Setup {
    /// Set over the daemon's own environment, in the order set.
    pub variables: Vec<(String, String)>,
    /// Added to the program's command line.
    pub arguments: Vec<String>,
    pub key: Option<String>,
    /// In the state directory, for a program that keeps a sign-in of its own there.
    pub profile: PathBuf,
}

impl Setup {
    pub fn environment(
        &self,
        environment: impl IntoIterator<Item = (OsString, OsString)>,
    ) -> Vec<(OsString, OsString)> {
        let mut environment: Vec<(OsString, OsString)> = environment.into_iter().collect();
        let home = environment.iter().find(|(name, _)| name == "HOME").map(|(_, home)| PathBuf::from(home));
        for (name, value) in self.variables(home.as_deref()) {
            environment.retain(|(had, _)| had != name.as_str());
            environment.push((name.into(), value));
        }
        environment
    }

    /// A program may echo its environment as it fails, and what it says is kept in a thread and told to its clients.
    pub(crate) fn hidden(&self, said: &str) -> String {
        let values = self.variables.iter().map(|(_, value)| value.as_str()).chain(self.key.as_deref());
        let mut secrets: Vec<&str> = values.filter(|value| value.chars().count() >= HIDDEN_FROM).collect();
        secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
        secrets.into_iter().fold(said.to_owned(), |said, secret| said.replace(secret, HIDDEN))
    }

    pub fn variables(&self, home: Option<&Path>) -> impl Iterator<Item = (String, OsString)> {
        self.variables.iter().map(move |(name, value)| {
            let value = match (FOLDERS.contains(&name.as_str()), home) {
                (true, Some(home)) => from_home(value, home),
                _ => OsString::from(value),
            };
            (name.clone(), value)
        })
    }
}

pub(crate) fn from_home(value: &str, home: &Path) -> OsString {
    match value.strip_prefix('~') {
        Some("") => home.as_os_str().to_owned(),
        Some(rest) if rest.starts_with('/') => home.join(&rest[1..]).into_os_string(),
        _ => OsString::from(value),
    }
}

/// At unquoted spaces; quotes group, and a backslash keeps the character after it, within double quotes only a `"`,
/// `\`, `$`, or `` ` ``.
pub fn words(arguments: &str) -> Vec<String> {
    let (mut words, mut word, mut quote, mut quoted) = (Vec::new(), String::new(), None, false);
    let mut chars = arguments.chars().peekable();
    while let Some(char) = chars.next() {
        if let Some(open) = quote {
            match char {
                _ if char == open => quote = None,
                '\\' if open == '"' && chars.peek().is_some_and(|next| matches!(next, '"' | '\\' | '$' | '`')) => {
                    word.extend(chars.next());
                }
                _ => word.push(char),
            }
            continue;
        }
        match char {
            '\'' | '"' => (quote, quoted) = (Some(char), true),
            _ if char.is_whitespace() => {
                if !word.is_empty() || quoted {
                    words.push(std::mem::take(&mut word));
                    quoted = false;
                }
            }
            '\\' if chars.peek().is_some_and(|next| next.is_whitespace() || matches!(next, '\'' | '"')) => {
                word.extend(chars.next());
            }
            _ => word.push(char),
        }
    }
    if !word.is_empty() || quoted {
        words.push(word);
    }
    words
}

#[derive(Clone, Serialize, Deserialize)]
struct StoredAccount {
    id: String,
    provider: String,
    name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    variables: Vec<Variable>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    arguments: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Variable {
    name: String,
    value: String,
}

#[derive(Serialize, Deserialize)]
struct File {
    version: u32,
    accounts: Vec<StoredAccount>,
}

struct LoadedAccount {
    stored: StoredAccount,
    launching: LaunchSetup,
}

impl LoadedAccount {
    fn launch(&self, profiles: &Path) {
        let variables = self.stored.variables.iter().map(|kept| (kept.name.clone(), kept.value.clone())).collect();
        let (arguments, key) = (words(&self.stored.arguments), self.stored.key.clone());
        self.launching.set(Setup { variables, arguments, key, profile: profiles.join(&self.stored.id) });
    }
}

/// The first account of each provider that the file has no record of is first among its provider's.
pub(crate) struct Accounts {
    path: PathBuf,
    profiles: PathBuf,
    held: Mutex<Vec<LoadedAccount>>,
    /// By id, as the threads run on them.
    running: Mutex<HashMap<String, Account>>,
    asking: LimitsPoller,
    list: ListSender,
}

impl Accounts {
    /// An account of a provider the daemon lacks is kept as it is. A file that is there but cannot be read is left as
    /// it is, since writing over it would lose every account it holds.
    pub(crate) fn open(path: PathBuf, profiles: PathBuf, agents: &Agents, list: ListSender) -> io::Result<Self> {
        let mut stored = match std::fs::read(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error),
            Ok(bytes) => {
                let unreadable = |why: String| {
                    io::Error::new(io::ErrorKind::InvalidData, format!("accounts.json cannot be read: {why}"))
                };
                let file: File = serde_json::from_slice(&bytes).map_err(|error| unreadable(error.to_string()))?;
                if file.version != VERSION {
                    let why =
                        format!("it is of version {}, and this lithiumd reads only version {VERSION}", file.version);
                    return Err(unreadable(why));
                }
                file.accounts
            }
        };
        for (kind, provider, _) in agents.providers() {
            if !stored.iter().any(|account| account.id == kind) {
                let first = StoredAccount {
                    id: kind.to_owned(),
                    provider: kind.to_owned(),
                    name: provider.name.clone(),
                    variables: Vec::new(),
                    arguments: String::new(),
                    key: None,
                };
                let at = stored.iter().position(|account| account.provider == kind).unwrap_or(stored.len());
                stored.insert(at, first);
            }
        }
        let held: Vec<LoadedAccount> = stored
            .into_iter()
            .map(|stored| {
                // The first account's agent is already registered with the provider, and is started as it says.
                let launching = match agents.providers().find(|(kind, ..)| *kind == stored.id) {
                    Some((.., first)) => first.clone(),
                    None => LaunchSetup::default(),
                };
                LoadedAccount { stored, launching }
            })
            .collect();
        for account in &held {
            account.launch(&profiles);
            if account.stored.id != account.stored.provider {
                agents.add(&account.stored.id, &account.stored.provider, account.launching.clone());
            }
        }
        let (running, asking) = (Mutex::default(), LimitsPoller::default());
        Ok(Self { path, profiles, held: Mutex::new(held), running, asking, list })
    }

    /// The one a thread of the agent `name` runs on, started as `launching` says.
    pub(crate) fn of(&self, name: &str, agent: &dyn Agent, launching: LaunchSetup) -> Account {
        let mut running = self.running();
        let made = || Account::telling(agent.hears_limits(), self.list.clone());
        let account = running.entry(name.to_owned()).or_insert_with(made).clone();
        account.launched(launching);
        account
    }

    /// The one whose limits are asked for outside any turn.
    pub(crate) fn asked(&self, name: &str) -> Account {
        let mut running = self.running();
        running.entry(name.to_owned()).or_insert_with(|| Account::telling(true, self.list.clone())).clone()
    }

    pub(crate) fn asking(&self) -> &LimitsPoller {
        &self.asking
    }

    fn limits(&self, name: &str) -> Option<Limits> {
        self.running().get(name).map(Account::limits)
    }

    /// Those whose provider the daemon has.
    pub(crate) fn listed(&self, agents: &Agents) -> Vec<lithium_protocol::Account> {
        let held = self.lock();
        held.iter()
            .filter_map(|account| {
                let stored = &account.stored;
                let (_, provider, _) = agents.providers().find(|(kind, ..)| *kind == stored.provider)?;
                let unheard = if provider.hears_limits { Limits::NotYetKnown } else { Limits::NoSource };
                let sign_in = match &stored.key {
                    Some(_) => SignIn::ApiKey,
                    None => SignIn::Login,
                };
                Some(lithium_protocol::Account {
                    id: stored.id.clone(),
                    provider: stored.provider.clone(),
                    name: stored.name.clone(),
                    variables: stored.variables.iter().map(|variable| variable.name.clone()).collect(),
                    arguments: provider.takes_arguments.then(|| stored.arguments.clone()),
                    sign_in: provider.takes_key.then_some(sign_in),
                    limits: self.limits(&stored.id).unwrap_or(unheard),
                })
            })
            .collect()
    }

    /// `own` is included so that the built-in test agent is named only to a thread on it.
    pub(crate) fn told_agents(&self, agents: &Agents, own: &str) -> Vec<String> {
        let accounts: Vec<String> = self.listed(agents).into_iter().map(|account| account.id).collect();
        agents.names().into_iter().filter(|agent| agent == own || accounts.contains(agent)).collect()
    }

    /// The file keeps `change` before it is carried out, and the list is told of it. The account's id, and the list's
    /// number that holds the change; the error says, for the user, why nothing changed.
    pub(crate) fn change(
        &self,
        agents: &Agents,
        remembered: &Remembered,
        change: AccountChange,
    ) -> Result<(String, u64), String> {
        // Every change but a new name starts the account's program otherwise, which may sign it in to another account
        // of the provider's.
        let starts_otherwise = !matches!(change, AccountChange::Rename { .. });
        let id = self.keep(agents, change)?;
        agents.forget_models(&id);
        if starts_otherwise {
            self.asking.afresh(&id, || self.forget_limits(&id));
        }
        agents.follow_commands(&self.list);
        // The agents that write are told again, as an account added or removed is one more or one fewer.
        let listed = self.list.send(ListChange::Accounts);
        Ok((id, listed.max(remembered.tell_writer())))
    }

    fn forget_limits(&self, name: &str) {
        if let Some(account) = self.running().get(name) {
            account.forget();
        }
    }

    fn keep(&self, agents: &Agents, change: AccountChange) -> Result<String, String> {
        let mut held = self.lock();
        let (index, mut stored) = match &change {
            AccountChange::Add { provider, name } => {
                let Some((kind, ..)) = agents.providers().find(|(kind, ..)| kind == provider) else {
                    return Err(format!("this daemon has no provider named \"{provider}\""));
                };
                let name = named(name)?;
                let taken = |id: &str| held.iter().any(|account| account.stored.id == id);
                let id = available_id(kind, &name, taken).ok_or("an account's name needs a letter or a digit")?;
                let stored = StoredAccount {
                    id,
                    provider: kind.to_owned(),
                    name,
                    variables: Vec::new(),
                    arguments: String::new(),
                    key: None,
                };
                (None, stored)
            }
            AccountChange::Rename { account, .. }
            | AccountChange::Remove { account }
            | AccountChange::SetVariable { account, .. }
            | AccountChange::UnsetVariable { account, .. }
            | AccountChange::SetArguments { account, .. }
            | AccountChange::SignInWithLogin { account }
            | AccountChange::SignInWithApiKey { account, .. } => {
                let Some(index) = held.iter().position(|held| held.stored.id == *account) else {
                    return Err(format!("this daemon has no account \"{account}\""));
                };
                (Some(index), held[index].stored.clone())
            }
        };
        let Some((_, provider, _)) = agents.providers().find(|(kind, ..)| *kind == stored.provider) else {
            return Err(format!("this daemon has no provider named \"{}\"", stored.provider));
        };
        let mut removed = false;
        match change {
            AccountChange::Add { .. } => {}
            AccountChange::Rename { name, .. } => stored.name = named(&name)?,
            AccountChange::Remove { .. } if stored.id == stored.provider => {
                return Err(format!("the first {} account cannot be removed", provider.name));
            }
            AccountChange::Remove { .. } => removed = true,
            AccountChange::SetVariable { name, value, .. } => {
                let name = name.trim();
                if name.is_empty() || name.contains(['=', '\0']) {
                    return Err("an environment variable's name cannot be empty or hold `=`".to_owned());
                }
                match stored.variables.iter_mut().find(|variable| variable.name == name) {
                    Some(variable) => variable.value = value,
                    None => stored.variables.push(Variable { name: name.to_owned(), value }),
                }
            }
            AccountChange::UnsetVariable { name, .. } => stored.variables.retain(|variable| variable.name != name),
            AccountChange::SetArguments { .. } if !provider.takes_arguments => {
                return Err(format!("{} takes no launch arguments", provider.name));
            }
            AccountChange::SetArguments { arguments, .. } => stored.arguments = arguments.trim().to_owned(),
            AccountChange::SignInWithLogin { .. } => stored.key = None,
            AccountChange::SignInWithApiKey { .. } if !provider.takes_key => {
                return Err(format!("{} signs in with no API key of Lithium's", provider.name));
            }
            AccountChange::SignInWithApiKey { key, .. } => {
                let key = key.trim();
                if key.is_empty() {
                    return Err("an API key cannot be empty".to_owned());
                }
                stored.key = Some(key.to_owned());
            }
        }
        let id = stored.id.clone();
        let mut accounts: Vec<StoredAccount> = held.iter().map(|held| held.stored.clone()).collect();
        match (index, removed) {
            (Some(index), true) => drop(accounts.remove(index)),
            (Some(index), false) => accounts[index] = stored.clone(),
            (None, _) => accounts.push(stored.clone()),
        }
        let file = File { version: VERSION, accounts };
        let bytes = serde_json::to_vec_pretty(&file).expect("the accounts can be written as JSON");
        replace(&self.path, &bytes).map_err(|error| format!("the daemon cannot keep the change: {error}"))?;
        match (index, removed) {
            (Some(index), true) => {
                held.remove(index);
                agents.remove(&id);
            }
            (Some(index), false) => {
                held[index].stored = stored;
                held[index].launch(&self.profiles);
            }
            (None, _) => {
                let account = LoadedAccount { stored, launching: LaunchSetup::default() };
                account.launch(&self.profiles);
                agents.add(&id, &account.stored.provider, account.launching.clone());
                held.push(account);
            }
        }
        Ok(id)
    }

    fn lock(&self) -> MutexGuard<'_, Vec<LoadedAccount>> {
        // Nothing panics while the lock is held, so it is never poisoned.
        self.held.lock().expect("the accounts are consistent")
    }

    fn running(&self) -> MutexGuard<'_, HashMap<String, Account>> {
        // Nothing panics while the lock is held, so it is never poisoned.
        self.running.lock().expect("the accounts are consistent")
    }
}

fn named(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("an account's name cannot be empty".to_owned());
    }
    Ok(name.to_owned())
}

fn available_id(provider: &str, name: &str, taken: impl Fn(&str) -> bool) -> Option<String> {
    let lower = name.to_lowercase();
    let mut slug = String::new();
    for char in lower.chars() {
        if char.is_ascii_alphanumeric() {
            slug.push(char);
        } else if !slug.ends_with('_') {
            slug.push('_');
        }
    }
    let slug: String = slug.trim_matches('_').chars().take(48).collect();
    if slug.is_empty() {
        return None;
    }
    let base = format!("{provider}_{slug}");
    if !taken(&base) {
        return Some(base);
    }
    (2..)
        .map(|suffix| {
            let suffix = format!("_{suffix}");
            format!("{}{suffix}", &base[..base.len().min(LONGEST_ID - suffix.len())])
        })
        .find(|id| !taken(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_arguments_are_split_as_a_shell_splits_them() {
        let split = words(r#"--add-dir "/a b" --name='x y' plain\ word -c "say \"hi\"" '' --end"#);

        assert_eq!(split, ["--add-dir", "/a b", "--name=x y", "plain word", "-c", "say \"hi\"", "", "--end"]);
    }
}
