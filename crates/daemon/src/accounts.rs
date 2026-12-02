//! The user's accounts with the providers, which threads run on, as T3 Code's provider instances are, kept in
//! `accounts.json` in the state directory, private to the user.
//!
//! A thread names its account as its agent. The first account of each provider is named as the provider is, and is
//! there whether or not the file is, so that every thread kept before there were accounts runs on it; it is never
//! removed, as T3 Code's default instances are not. The file is written whole at each change, as the projects are.
//!
//! The values of an account's variables and its API key are kept in that file and nowhere else. They are handed to
//! the account's provider's own program, in its environment, and are never written to the log, a thread, or anything
//! a client is sent: a client is told only the variables' names, and whether a key is set; and what a program says of
//! why it failed is kept and told with each of them hidden, as [`Setup::hidden`] says.

use crate::agent::{Asker, Commander, Constructor, Lister};
use crate::daemon::Agents;
use crate::store::replace;
use crate::writer::Write;
use lithium_protocol::{Account, AccountChange, Limits, SignIn};
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::broadcast;

/// The version of the file's shape. A daemon refuses a file of another, which it would misread.
const VERSION: u32 = 1;

/// The longest an account's id is, as T3 Code bounds an instance's.
const LONGEST_ID: usize = 64;

/// The variables whose value names a folder, whose leading `~` T3 Code reads as the home folder, since the program
/// they are handed to reads no `~` itself.
const FOLDERS: &[&str] = &["CODEX_HOME", "CLAUDE_CONFIG_DIR"];

/// What stands in place of an account's value or key in what its program says.
const HIDDEN: &str = "[hidden]";

/// The fewest characters of a value or key that is hidden in what its program says.
const HIDDEN_FROM: usize = 8;

/// A provider whose program threads run on, under each of the user's accounts with it, as
/// [`Agents::provide`](crate::Agents::provide) registers it.
pub struct Provider {
    /// The provider's name for the user, which its first account is called by until the user renames it.
    pub name: String,
    /// Whether its program tells of the user's usage limits, during turns or as asked after them.
    pub hears_limits: bool,
    /// Whether its program takes launch arguments from the user, as T3 Code's settings of it do.
    pub takes_arguments: bool,
    /// Whether its program can sign in with an API key the user gives, as T3 Code's settings of it offer.
    pub takes_key: bool,
    /// Makes the agent the threads of one account run on, whose program is started as `Launching` says at the time.
    pub agent: Arc<dyn Fn(Launching) -> Provided + Send + Sync>,
}

/// The agent of one account, as a [`Provider`] makes it.
pub struct Provided {
    pub constructor: Constructor,
    pub lister: Lister,
    pub commander: Commander,
    /// How its provider is asked for the user's usage limits outside any turn, if it can be.
    pub asker: Option<Asker>,
    /// The folders in which its provider says the commands it offers have changed, if it says.
    pub changed: Option<broadcast::Receiver<PathBuf>>,
    /// Whether its provider learns the models it offers as it goes, so that they are listed anew each time.
    pub live: bool,
    /// How it writes the text Lithium has written for the user, if its provider writes.
    pub writer: Option<Write>,
}

/// How an account's program is started, read as each program starts, so that a change applies to the programs started
/// after it, as T3 Code's settings do. Clones share it.
#[derive(Clone, Default)]
pub struct Launching(Arc<Mutex<Setup>>);

impl Launching {
    /// How the account's program is started now.
    pub fn now(&self) -> Setup {
        self.lock().clone()
    }

    fn set(&self, setup: Setup) {
        *self.lock() = setup;
    }

    /// An account's program started as `setup` says, whatever it is changed to.
    #[cfg(test)]
    pub(crate) fn of(setup: Setup) -> Self {
        Self(Arc::new(Mutex::new(setup)))
    }

    fn lock(&self) -> MutexGuard<'_, Setup> {
        // Nothing panics while the lock is held, so it is never poisoned.
        self.0.lock().expect("an account's setup is consistent")
    }
}

/// How an account's program is started.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Setup {
    /// Set over the daemon's own environment, in the order set.
    pub variables: Vec<(String, String)>,
    /// Added to the program's command line, the user's words split as a shell splits them.
    pub arguments: Vec<String>,
    /// The API key the program signs in with, if it signs in with one.
    pub key: Option<String>,
    /// The account's own folder in the state directory, for a program that keeps a sign-in of its own there.
    pub profile: PathBuf,
}

impl Setup {
    /// `environment`, the daemon's, with the account's variables over it, as T3 Code merges an instance's.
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

    /// `said`, what the account's program or its provider said of why it failed, with each of the account's values
    /// and its key in it written as [`HIDDEN`], the longest first, but for one shorter than [`HIDDEN_FROM`] characters,
    /// which ordinary words could not be told from: a program may echo its environment as it fails, and what it says
    /// is kept in a thread and told to its clients.
    pub(crate) fn hidden(&self, said: &str) -> String {
        let values = self.variables.iter().map(|(_, value)| value.as_str()).chain(self.key.as_deref());
        let mut secrets: Vec<&str> = values.filter(|value| value.chars().count() >= HIDDEN_FROM).collect();
        secrets.sort_by_key(|secret| std::cmp::Reverse(secret.len()));
        secrets.into_iter().fold(said.to_owned(), |said, secret| said.replace(secret, HIDDEN))
    }

    /// The account's variables, each with its value as its program is given it, a leading `~` of a folder's read as
    /// `home`.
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

/// `value`, with a leading `~` read as `home`.
pub(crate) fn from_home(value: &str, home: &Path) -> OsString {
    match value.strip_prefix('~') {
        Some("") => home.as_os_str().to_owned(),
        Some(rest) if rest.starts_with('/') => home.join(&rest[1..]).into_os_string(),
        _ => OsString::from(value),
    }
}

/// `arguments` split into words as T3 Code splits an instance's launch arguments: at unquoted spaces, with single and
/// double quotes grouping, a backslash keeping a space or a quote after it, and, within double quotes, a backslash
/// keeping a `"`, `\`, `$`, or `` ` `` after it.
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

/// An account as the file keeps it.
#[derive(Clone, Serialize, Deserialize)]
struct Stored {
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

/// What the file holds.
#[derive(Serialize, Deserialize)]
struct File {
    version: u32,
    accounts: Vec<Stored>,
}

/// An account, and how its program is started now.
struct Held {
    stored: Stored,
    launching: Launching,
}

impl Held {
    /// Has the account's program started as the account now says, in its own folder among `profiles`.
    fn launch(&self, profiles: &Path) {
        let variables = self.stored.variables.iter().map(|kept| (kept.name.clone(), kept.value.clone())).collect();
        let (arguments, key) = (words(&self.stored.arguments), self.stored.key.clone());
        self.launching.set(Setup { variables, arguments, key, profile: profiles.join(&self.stored.id) });
    }
}

/// The accounts, held as the file holds them, with the first account of each provider that the file has no record of
/// first among its provider's.
pub(crate) struct Accounts {
    path: PathBuf,
    profiles: PathBuf,
    held: Mutex<Vec<Held>>,
}

impl Accounts {
    /// The accounts kept at `path`, with their own folders in `profiles`, and the first of each provider `agents`
    /// has, each registered among `agents` if its provider is there. An account of a provider the daemon lacks is
    /// kept as it is. The error says why a file that is there cannot be read, which the daemon leaves as it is, since
    /// writing over it would lose every account it holds.
    pub(crate) fn open(path: PathBuf, profiles: PathBuf, agents: &Agents) -> io::Result<Self> {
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
                let first = Stored {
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
        let held: Vec<Held> = stored
            .into_iter()
            .map(|stored| {
                // The first account's agent was registered with the provider, and is started as it says.
                let launching = match agents.providers().find(|(kind, ..)| *kind == stored.id) {
                    Some((.., first)) => first.clone(),
                    None => Launching::default(),
                };
                Held { stored, launching }
            })
            .collect();
        for account in &held {
            account.launch(&profiles);
            if account.stored.id != account.stored.provider {
                agents.add(&account.stored.id, &account.stored.provider, account.launching.clone());
            }
        }
        Ok(Self { path, profiles, held: Mutex::new(held) })
    }

    /// Every account, in the order the user added them, the first of each provider first among its provider's, with
    /// its limits as `limits` tells them by the account's id, for a client.
    pub(crate) fn listed(&self, agents: &Agents, limits: impl Fn(&str) -> Option<Limits>) -> Vec<Account> {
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
                Some(Account {
                    id: stored.id.clone(),
                    provider: stored.provider.clone(),
                    name: stored.name.clone(),
                    variables: stored.variables.iter().map(|variable| variable.name.clone()).collect(),
                    arguments: provider.takes_arguments.then(|| stored.arguments.clone()),
                    sign_in: provider.takes_key.then_some(sign_in),
                    limits: limits(&stored.id).unwrap_or(unheard),
                })
            })
            .collect()
    }

    /// Carries out `change`, which the file keeps before it is carried out, registering an account added among
    /// `agents` and taking one removed from them, and returns the id of the account it changed. The error says, for
    /// the user, why nothing changed.
    pub(crate) fn change(&self, agents: &Agents, change: AccountChange) -> Result<String, String> {
        let mut held = self.lock();
        let (index, mut stored) = match &change {
            AccountChange::Add { provider, name } => {
                let Some((kind, ..)) = agents.providers().find(|(kind, ..)| kind == provider) else {
                    return Err(format!("this daemon has no provider named \"{provider}\""));
                };
                let name = named(name)?;
                let taken = |id: &str| held.iter().any(|account| account.stored.id == id);
                let id = available_id(kind, &name, taken).ok_or("an account's name needs a letter or a digit")?;
                let stored = Stored {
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
        let mut accounts: Vec<Stored> = held.iter().map(|held| held.stored.clone()).collect();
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
                let account = Held { stored, launching: Launching::default() };
                account.launch(&self.profiles);
                agents.add(&id, &account.stored.provider, account.launching.clone());
                held.push(account);
            }
        }
        Ok(id)
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Held>> {
        // Nothing panics while the lock is held, so it is never poisoned.
        self.held.lock().expect("the accounts are consistent")
    }
}

/// `name` without the spaces around it, or why it cannot name an account.
fn named(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("an account's name cannot be empty".to_owned());
    }
    Ok(name.to_owned())
}

/// The id an account of `provider` named `name` takes, as T3 Code derives an instance's from its label: the provider's
/// name and the account's, in lower case with every run of other characters than letters and digits made one `_`,
/// and a number after it where another account has that id; or `None` for a name with no letter or digit.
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

    /// Launch arguments reach the program as the words T3 Code makes of them, so that one quoted value is one word.
    #[test]
    fn launch_arguments_are_split_as_a_shell_splits_them() {
        let split = words(r#"--add-dir "/a b" --name='x y' plain\ word -c "say \"hi\"" '' --end"#);

        assert_eq!(split, ["--add-dir", "/a b", "--name=x y", "plain word", "-c", "say \"hi\"", "", "--end"]);
    }
}
