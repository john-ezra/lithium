//! A provider is enabled once per machine. Its accounts keep their names and launch arguments, so older threads
//! still resolve the same agent. All sign-in belongs to the provider's CLI.

use crate::account::Account;
use crate::agent::{Agent, Asker, Commander, Constructor, Lister, SignInCheck};
use crate::agents::Agents;
use crate::limits::LimitsPoller;
use crate::proxies::Proxies;
use crate::remembered::Remembered;
use crate::secrets::Secrets;
use crate::store::replace;
use crate::thread::{ListChange, ListSender};
use crate::writer::WriteFn;
use lithium_protocol::{AccountChange, AccountVariable, Limits, OptionValue, SendId, home, private_folder};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::{broadcast, watch};

/// A daemon refuses a file of another version, which it would misread.
const PRESETS: u32 = 2;
const PROFILES: u32 = 3;
const VARIABLES: u32 = 4;

const LONGEST_ID: usize = 64;

/// Well under what a system lets one variable of a program's environment hold.
const LONGEST_VALUE: usize = 32 * 1024;

pub(crate) fn sign_in_again(provider: &str) -> String {
    format!(
        "{provider} needs you to sign in. Choose Agent > Sign in, or select this conversation's machine and account \
         in Settings > Accounts. Then send your message again."
    )
}

pub(crate) const PREVIOUS_LOGIN_BUSY: &str = "Background agents or commands are still running under the account's \
                                             previous sign-in or variables. Wait for them to finish, then try again.";

/// The option that sets how fast a provider's models answer, and its value at which they use up an account's limits no
/// sooner than usual.
pub type StandardSpeed = (String, OptionValue);

pub struct Provider {
    /// Also the first account's name, until the user renames it.
    pub name: String,
    /// Looked up on the daemon's PATH without running anything or checking credentials.
    pub programs: &'static [&'static str],
    pub hears_limits: bool,
    pub takes_arguments: bool,
    /// `None` where its models answer at one speed.
    pub standard_speed: Option<StandardSpeed>,
    pub agent: Arc<dyn Fn(LaunchSetup) -> ProviderParts + Send + Sync>,
}

impl Provider {
    pub fn missing_programs(&self) -> Vec<&'static str> {
        self.programs.iter().copied().filter(|name| required_program(&self.name, name).is_err()).collect()
    }
}

pub(crate) fn required_program(provider: &str, name: &str) -> Result<PathBuf, String> {
    let mut problem = None;
    if let Some(path) = std::env::var_os("PATH") {
        for folder in std::env::split_paths(&path) {
            match lithium_protocol::check_program(&folder, name.as_ref()) {
                Ok(Some(found)) => return Ok(found),
                Ok(None) => problem = Some(format!("`{name}` on the daemon's PATH is not executable.")),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => problem = Some(format!("Cannot check `{name}` on the daemon's PATH: {error}")),
            }
        }
    }
    Err(problem.unwrap_or_else(|| format!("{provider} needs `{name}` on the daemon's PATH.")))
}

pub struct ProviderParts {
    pub constructor: Constructor,
    pub lister: Lister,
    pub commander: Commander,
    pub asker: Option<Asker>,
    pub sign_in: Option<SignInCheck>,
    /// The folders in which the provider says the commands it offers have changed.
    pub changed: Option<broadcast::Receiver<PathBuf>>,
    /// Its provider learns the models it offers as it goes, so they are listed anew each time.
    pub live: bool,
    pub writer: Option<WriteFn>,
}

/// A CLIProxyAPI connection an entry runs through. The entry keeps nothing of its own: what its programs start by is
/// asked of the connection as each one starts, so it is always what the connection says then.
pub(crate) trait Through: Send + Sync {
    /// Whether the connection takes work. The error says, for the user, why it takes none.
    fn offered(&self) -> Result<(), String>;

    /// What a program starts by. The error says, for the user, why none may start.
    fn setup(&self) -> SetupFuture;
}

pub(crate) type SetupFuture = Pin<Box<dyn Future<Output = Result<Setup, String>> + Send>>;

/// Read as each program starts, so that a change applies to the programs started after it.
#[derive(Clone)]
pub struct LaunchSetup {
    setup: Arc<Mutex<Read>>,
    /// Set for an entry that runs through a connection, whose programs start by nothing `setup` holds.
    through: Option<Arc<dyn Through>>,
    /// Claimed on the home that actually signs in. Presets use the first account's claim.
    signing_in: Arc<tokio::sync::Mutex<()>>,
    refreshed: watch::Sender<()>,
    login_changed: watch::Sender<()>,
    /// Shared by all accounts of this provider, including threads already open.
    enabled: watch::Sender<bool>,
}

#[derive(Default)]
struct Read {
    setup: Setup,
    /// Why no program may start as it says, in words for the user.
    cannot_start: Option<String>,
}

/// A provider process opened before a refresh may still be using the previous login.
#[derive(Clone)]
pub(crate) struct ProviderGeneration(watch::Receiver<()>);

impl ProviderGeneration {
    pub(crate) fn current(&self) -> bool {
        matches!(self.0.has_changed(), Ok(false))
    }
}

impl Default for LaunchSetup {
    fn default() -> Self {
        Self {
            setup: Arc::default(),
            through: None,
            signing_in: Arc::default(),
            refreshed: watch::Sender::new(()),
            login_changed: watch::Sender::new(()),
            enabled: watch::Sender::new(true),
        }
    }
}

impl LaunchSetup {
    fn another_account(&self) -> Self {
        Self { enabled: self.enabled.clone(), ..Self::default() }
    }

    /// An entry of this provider that runs through a connection, sharing the provider's switch.
    pub(crate) fn through(&self, connection: Arc<dyn Through>) -> Self {
        Self { through: Some(connection), ..self.another_account() }
    }

    pub(crate) fn runs_through(&self) -> bool {
        self.through.is_some()
    }

    /// What a thread of an entry that runs through a connection is told where one on an account of the provider's
    /// would be told to sign in, which here mends nothing.
    pub(crate) fn refused_through(&self) -> Option<String> {
        let refused = "The proxy this runs through refused the request as not signed in. Check the accounts it pools \
                       and its API keys in CLIProxyAPI, then send your message again.";
        self.runs_through().then(|| refused.to_owned())
    }

    /// Why the entry takes no work though its provider is on, for the user.
    pub(crate) fn not_offered(&self) -> Option<String> {
        self.through.as_ref()?.offered().err()
    }

    pub(crate) fn claim_sign_in(&self) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        self.signing_in.clone().try_lock_owned().ok()
    }

    pub(crate) fn set_enabled(&self, enabled: bool) {
        self.enabled.send_replace(enabled);
    }

    /// Whether it takes work: its provider is on, and so is the connection it runs through, where it runs through one.
    pub(crate) fn enabled(&self) -> bool {
        *self.enabled.borrow() && self.not_offered().is_none()
    }

    /// The provider's switch alone. What a connection that takes no work stops is said as a program would start, by
    /// [`Self::now`], which says why.
    pub(crate) fn follow(&self) -> watch::Receiver<bool> {
        self.enabled.subscribe()
    }

    /// Independent of availability so a refresh leaves threads waiting on the provider switch alone.
    pub(crate) fn generation(&self) -> ProviderGeneration {
        ProviderGeneration(self.refreshed.subscribe())
    }

    /// Checking models or usage alone leaves an open conversation's process usable. A sign-in, or a change to the
    /// account's variables, leaves it on what the account no longer uses.
    pub(crate) fn login_generation(&self) -> ProviderGeneration {
        ProviderGeneration(self.login_changed.subscribe())
    }

    pub(crate) fn invalidate(&self) {
        self.refreshed.send_replace(());
    }

    /// What a program starts by. The error says, for the user, why none may start: one started without a variable the
    /// account had, whose saved value cannot be read or which was removed with the account, or apart from the
    /// connection the entry runs through, would run on other credentials than the user chose.
    pub async fn now(&self) -> Result<Setup, String> {
        match &self.through {
            Some(connection) => connection.setup().await,
            None => self.kept(),
        }
    }

    /// As the account's own record says, for the provider's sign-in, which only such an account has.
    pub(crate) fn kept(&self) -> Result<Setup, String> {
        if self.through.is_some() {
            return Err("This runs through a CLIProxyAPI connection, which has no sign-in of its own.".to_owned());
        }
        let read = self.lock();
        read.cannot_start.clone().map_or_else(|| Ok(read.setup.clone()), Err)
    }

    /// A program opened before this still runs on what the entry no longer uses, so its next turn starts another.
    pub(crate) fn restart_programs(&self) {
        self.login_changed.send_replace(());
    }

    /// Known even of a setup no program may start on.
    pub(crate) fn home(&self) -> Option<PathBuf> {
        self.lock().setup.home().map(Path::to_owned)
    }

    fn set(&self, setup: Setup, cannot_start: Option<String>) {
        *self.lock() = Read { setup, cannot_start };
    }

    /// The account was removed with its variables. Its threads still hold this, so nothing of the variables stays in
    /// it, and no program starts by it, for the reason given, until an account is made again under its id.
    fn forget_variables(&self, why: String) {
        {
            let mut read = self.lock();
            read.setup.variables.clear();
            read.cannot_start = Some(why);
        }
        self.login_changed.send_replace(());
    }

    #[cfg(test)]
    pub(crate) fn of(setup: Setup) -> Self {
        Self { setup: Arc::new(Mutex::new(Read { setup, cannot_start: None })), ..Self::default() }
    }

    fn lock(&self) -> MutexGuard<'_, Read> {
        // Nothing panics while the lock is held, so it is never poisoned.
        self.setup.lock().expect("an account's setup is consistent")
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Setup {
    /// Added to the program's command line.
    pub arguments: Vec<String>,
    pub(crate) profile: Option<(String, PathBuf)>,
    /// In the order the user entered them, each with its value as the program is to read it.
    pub(crate) variables: Vec<(String, String)>,
    /// Variables the daemon may have inherited that the program must start without.
    pub(crate) without: Vec<&'static str>,
}

/// The variables that name the folder of a provider's CLI, and those of a login or an endpoint the daemon may have
/// inherited, which can take precedence over that folder.
fn folder_variables(provider: &str) -> (&'static [&'static str], &'static [&'static str]) {
    match provider {
        "codex" => (
            &["CODEX_HOME"],
            &["CODEX_API_KEY", "OPENAI_API_KEY", "OPENAI_BASE_URL", "CODEX_ACCESS_TOKEN", "CODEX_SQLITE_HOME"],
        ),
        "claude" => (
            &["CLAUDE_CONFIG_DIR", "CLAUDE_SECURESTORAGE_CONFIG_DIR"],
            &[
                "ANTHROPIC_API_KEY",
                "ANTHROPIC_AUTH_TOKEN",
                "ANTHROPIC_BASE_URL",
                "ANTHROPIC_API_KEY_HELPER",
                "CLAUDE_CODE_OAUTH_TOKEN",
                "CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR",
                "CLAUDE_CODE_USE_BEDROCK",
                "CLAUDE_CODE_USE_VERTEX",
                "CLAUDE_CODE_USE_FOUNDRY",
            ],
        ),
        _ => unreachable!("only Claude and Codex support isolated accounts"),
    }
}

/// The variables of a login or an endpoint of the provider's that the daemon may have inherited, any of which would
/// have a program that is to run through a connection run on something else. Where Codex keeps its state is not one.
pub(crate) fn inherited_login(provider: &str) -> Vec<&'static str> {
    let (_, inherited) = folder_variables(provider);
    inherited.iter().copied().filter(|name| *name != "CODEX_SQLITE_HOME").collect()
}

impl Setup {
    pub fn home(&self) -> Option<&Path> {
        self.profile.as_ref().map(|(_, home)| home.as_path())
    }

    /// Apply after the daemon's environment, and before what Lithium sets for the launch itself. The login or endpoint
    /// an account with its own folder inherited goes first, with whatever else the program is to start without. The
    /// account's variables may then name one anew, and its folder outranks them.
    pub fn apply(&self, command: &mut tokio::process::Command) {
        let folder = self.profile.as_ref().map(|(provider, home)| (folder_variables(provider), home));
        let inherited = folder.iter().flat_map(|((_, inherited), _)| inherited.iter());
        for name in inherited.chain(&self.without) {
            command.env_remove(name);
        }
        for (name, value) in &self.variables {
            command.env(name, value);
        }
        if let Some(((names, _), home)) = folder {
            for name in names {
                command.env(name, home);
            }
        }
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
    #[serde(default, skip_serializing_if = "String::is_empty")]
    arguments: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    home: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    variables: Vec<StoredVariable>,
}

#[derive(Clone, Serialize, Deserialize)]
struct StoredVariable {
    name: String,
    #[serde(flatten)]
    value: StoredValue,
}

/// Written beside the name as `value`, or as `secret` for a sensitive one: the id its value is kept under in the
/// daemon's secrets, which is all the file holds of it.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum StoredValue {
    Value(String),
    Secret(SendId),
}

impl StoredVariable {
    fn secret(&self) -> Option<SendId> {
        match self.value {
            StoredValue::Secret(id) => Some(id),
            StoredValue::Value(_) => None,
        }
    }

    /// As an interface is told of it.
    fn told(&self) -> AccountVariable {
        let value = match &self.value {
            StoredValue::Value(value) => Some(value.clone()),
            StoredValue::Secret(_) => None,
        };
        AccountVariable { name: self.name.clone(), sensitive: value.is_none(), value }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct File {
    version: u32,
    #[serde(default)]
    enabled_providers: BTreeSet<String>,
    accounts: Vec<StoredAccount>,
}

impl File {
    pub(crate) fn read(path: &Path) -> io::Result<Option<Self>> {
        match std::fs::read(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
            Ok(bytes) => {
                let unreadable = |why: String| {
                    io::Error::new(io::ErrorKind::InvalidData, format!("accounts.json cannot be read: {why}"))
                };
                let mut file: File = serde_json::from_slice(&bytes).map_err(|error| unreadable(error.to_string()))?;
                if !matches!(file.version, 1 | PRESETS | PROFILES | VARIABLES) {
                    return Err(unreadable(format!("unsupported version {}", file.version)));
                }
                for account in &mut file.accounts {
                    if let Some(home) = &account.home
                        && (file.version < PROFILES
                            || !home.is_absolute()
                            || account.id == account.provider
                            || !matches!(account.provider.as_str(), "claude" | "codex"))
                    {
                        return Err(unreadable("invalid account folder".into()));
                    }
                    // The first file kept keys and variables in itself, which no later daemon takes up. Only this
                    // version holds variables entered since.
                    if file.version != VARIABLES {
                        account.variables.clear();
                    }
                }
                Ok(Some(file))
            }
        }
    }

    fn save(&mut self, path: &Path) -> io::Result<()> {
        // An older daemon would otherwise run these threads on the provider's default account, or without their
        // variables, which its next save would drop.
        self.version = if self.accounts.iter().any(|account| !account.variables.is_empty()) {
            VARIABLES
        } else if self.accounts.iter().any(|account| account.home.is_some()) {
            PROFILES
        } else {
            PRESETS
        };
        let bytes = serde_json::to_vec_pretty(self)?;
        replace(path, &bytes)
    }
}

struct Held {
    accounts: Vec<LoadedAccount>,
    /// By its id, what each account removed since the daemon started had its programs start by, which its threads
    /// still hold. An account made again under the id takes it up, and those threads go on as the new one says.
    removed: HashMap<String, LaunchSetup>,
    enabled: BTreeSet<String>,
    takes_work: bool,
    missing: HashMap<String, Vec<String>>,
}

impl Held {
    fn file(&self) -> File {
        let accounts = self.accounts.iter().map(|account| account.stored.clone()).collect();
        File { version: PRESETS, enabled_providers: self.enabled.clone(), accounts }
    }

    fn named(&self, name: &str, provider: &str, isolated: bool, except: Option<&str>) -> Result<String, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("An account name cannot be empty.".into());
        }
        let lower = name.to_lowercase();
        if self.accounts.iter().any(|account| {
            let other = &account.stored;
            other.provider == provider
                && (isolated || other.home.is_some())
                && except != Some(other.id.as_str())
                && other.name.to_lowercase() == lower
        }) {
            return Err("This provider already has an account with that name.".into());
        }
        Ok(name.to_owned())
    }

    fn apply(&self, kind: &str, setup: &LaunchSetup) {
        let active = self.takes_work && self.enabled.contains(kind) && !self.missing.contains_key(kind);
        if setup.enabled() != active {
            setup.set_enabled(active);
        }
    }
}

struct LoadedAccount {
    stored: StoredAccount,
    launching: LaunchSetup,
}

impl LoadedAccount {
    fn launch(&self, secrets: &Secrets) {
        let stored = &self.stored;
        let mut unreadable = None;
        let variables = stored.variables.iter().filter_map(|variable| {
            let value = match &variable.value {
                StoredValue::Value(value) => value.clone(),
                StoredValue::Secret(id) => secrets.read(*id).ok().or_else(|| {
                    unreadable.get_or_insert_with(|| {
                        format!(
                            "{} cannot start: the saved value of its variable {} cannot be read. Enter it again in \
                             Settings > Providers > Launch options.",
                            stored.name, variable.name
                        )
                    });
                    None
                })?,
            };
            Some((variable.name.clone(), value))
        });
        let setup = Setup {
            arguments: words(&stored.arguments),
            profile: stored.home.clone().map(|home| (stored.provider.clone(), home)),
            variables: variables.collect(),
            without: Vec::new(),
        };
        self.launching.set(setup, unreadable);
    }
}

/// The error says, for the user, why the account of the provider named `provider` cannot have a variable of the name.
fn variable_named(name: &str, stored: &StoredAccount, provider: &str) -> Result<(), String> {
    if !AccountVariable::named(name) {
        return Err(AccountVariable::NAMED.to_owned());
    }
    let kind = stored.provider.as_str();
    if kind == "claude" && crate::claude::launch::OWN.contains(&name) {
        return Err(format!(
            "Lithium decides {name} itself for every program it starts on {}, so a variable cannot set it.",
            stored.name
        ));
    }
    // Every account has the folder Lithium gives it, its own or the provider's default, which its sign-in, the skill
    // library and the shared preferences go by. A variable would move its conversations and its check to another.
    if matches!(kind, "claude" | "codex") && folder_variables(kind).0.contains(&name) {
        return Err(format!(
            "{name} names the folder {provider} keeps its sign-in and settings in, which Lithium decides for every \
             account and preset. For a separate folder, choose Add {provider} account."
        ));
    }
    Ok(())
}

/// The first account of each provider that the file has no record of is first among its provider's.
pub(crate) struct Accounts {
    path: PathBuf,
    secrets: Secrets,
    /// Each of its connections is an agent beside the accounts, and is listed with them.
    proxies: Arc<Proxies>,
    #[cfg(unix)]
    pub(crate) preferences: crate::provider_preferences::Preferences,
    held: Mutex<Held>,
    /// By id, as the threads run on them.
    running: Mutex<HashMap<String, Account>>,
    asking: LimitsPoller,
    refreshing: tokio::sync::Mutex<()>,
    list: ListSender,
}

impl Accounts {
    /// An account of a provider the daemon lacks is kept as it is. A file that is there but cannot be read is left as
    /// it is, since writing over it would lose every account it holds.
    pub(crate) fn open(
        path: PathBuf,
        secrets: Secrets,
        proxies: Arc<Proxies>,
        agents: &Agents,
        list: ListSender,
        takes_work: bool,
        used: impl FnOnce() -> HashSet<String>,
    ) -> io::Result<Self> {
        let previous = File::read(&path)?;
        let upgrade = previous.as_ref().is_some_and(|file| file.version == 1);
        let migrate = previous.is_none() || upgrade;
        let mut file = previous.unwrap_or_else(|| File {
            version: PRESETS,
            accounts: Vec::new(),
            enabled_providers: BTreeSet::new(),
        });
        let stored = &mut file.accounts;
        for (kind, provider, _) in agents.providers() {
            if !stored.iter().any(|account| account.id == kind) {
                let first = StoredAccount {
                    id: kind.to_owned(),
                    provider: kind.to_owned(),
                    name: provider.name.clone(),
                    arguments: String::new(),
                    home: None,
                    variables: Vec::new(),
                };
                let at = stored.iter().position(|account| account.provider == kind).unwrap_or(stored.len());
                stored.insert(at, first);
            }
        }
        // Version 1 created an entry for every supported provider on the first edit. Only actual use is evidence.
        if migrate {
            let used = used();
            file.enabled_providers = stored
                .iter()
                .filter(|account| used.contains(&account.id))
                .map(|account| account.provider.clone())
                .collect();
            if upgrade {
                // Preserve the original privately. No later version takes up or passes on its keys or variables.
                std::fs::hard_link(&path, path.with_extension("v1.json"))?;
            }
            // Even an empty choice is final. Never infer consent again on a later restart.
            file.save(&path)?;
        }
        let accounts: Vec<LoadedAccount> = file
            .accounts
            .into_iter()
            .map(|stored| {
                // The first account's agent is already registered with the provider, and is started as it says.
                let launching = match agents.providers().find(|(kind, ..)| *kind == stored.provider) {
                    Some((.., first)) if stored.id == stored.provider => first.clone(),
                    Some((.., first)) => first.another_account(),
                    None => LaunchSetup::default(),
                };
                LoadedAccount { stored, launching }
            })
            .collect();
        let held = Held {
            accounts,
            removed: HashMap::new(),
            enabled: file.enabled_providers,
            takes_work,
            missing: missing_programs(agents, takes_work),
        };
        for (kind, _, setup) in agents.providers() {
            held.apply(kind, setup);
        }
        for account in &held.accounts {
            account.launch(&secrets);
            if account.stored.id != account.stored.provider {
                agents.add(&account.stored.id, &account.stored.provider, account.launching.clone());
            }
        }
        let (running, asking) = (Mutex::default(), LimitsPoller::default());
        Ok(Self {
            #[cfg(unix)]
            preferences: crate::provider_preferences::Preferences::new(
                path.with_file_name("provider-preferences.json"),
                list.clone(),
            ),
            path,
            secrets,
            proxies,
            held: Mutex::new(held),
            running,
            asking,
            refreshing: Default::default(),
            list,
        })
    }

    /// The one a thread of the agent `name` runs on, started as `launching` says.
    pub(crate) fn of(&self, name: &str, agent: &dyn Agent, launching: LaunchSetup) -> Account {
        let mut running = self.running();
        // Through a connection, what the program reports is of whichever account the proxy chose for that request.
        let hears = agent.hears_limits() && !launching.runs_through();
        let made = || Account::telling(hears, self.list.clone());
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

    /// Whether the provider is switched on here and its programs are installed, so that it may be asked anything.
    pub(crate) fn runs(&self, provider: &str) -> bool {
        let held = self.lock();
        held.takes_work && held.enabled.contains(provider) && !held.missing.contains_key(provider)
    }

    #[cfg_attr(windows, expect(dead_code, reason = "only the library engine uses it, which Windows lacks yet"))]
    pub(crate) fn enabled_harnesses(&self) -> BTreeSet<lithium_protocol::configuration::Harness> {
        use lithium_protocol::configuration::Harness;
        let held = self.lock();
        Harness::ALL.into_iter().filter(|h| held.takes_work && held.enabled.contains(h.id())).collect()
    }

    pub(crate) fn profile_homes(&self) -> Vec<(String, String, PathBuf)> {
        self.lock()
            .accounts
            .iter()
            .filter_map(|account| {
                let stored = &account.stored;
                Some((stored.id.clone(), stored.provider.clone(), stored.home.clone()?))
            })
            .collect()
    }

    /// Those whose provider the daemon has, as everything but an interface that shows their launch options is told of
    /// them: without their variables.
    pub(crate) fn listed(&self, agents: &Agents) -> Vec<lithium_protocol::Account> {
        self.listed_to(agents, false)
    }

    /// With each account's variables only where `variables`, and never a sensitive one's value. After each
    /// provider's accounts come the CLIProxyAPI connections, each as the agent it is for that provider.
    pub(crate) fn listed_to(&self, agents: &Agents, variables: bool) -> Vec<lithium_protocol::Account> {
        let mut listed = self.stored(agents, variables);
        for entry in self.proxies.entries(agents) {
            let last = listed.iter().rposition(|account| account.provider == entry.provider);
            listed.insert(last.map_or(listed.len(), |last| last + 1), entry);
        }
        listed
    }

    fn stored(&self, agents: &Agents, variables: bool) -> Vec<lithium_protocol::Account> {
        let held = self.lock();
        held.accounts
            .iter()
            .filter_map(|account| {
                let stored = &account.stored;
                let (_, provider, _) = agents.providers().find(|(kind, ..)| *kind == stored.provider)?;
                let unheard = if provider.hears_limits { Limits::NotYetKnown } else { Limits::NoSource };
                Some(lithium_protocol::Account {
                    id: stored.id.clone(),
                    provider: stored.provider.clone(),
                    name: stored.name.clone(),
                    enabled: held.takes_work && held.enabled.contains(&stored.provider),
                    isolated: stored.home.is_some(),
                    #[cfg(unix)]
                    preferences: self.preferences.listed(&stored.id),
                    #[cfg(windows)]
                    preferences: Vec::new(),
                    missing_programs: held.missing.get(&stored.provider).cloned().unwrap_or_default(),
                    arguments: provider.takes_arguments.then(|| stored.arguments.clone()),
                    variables: stored.variables.iter().filter(|_| variables).map(StoredVariable::told).collect(),
                    through: None,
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
    pub(crate) fn change(&self, daemon: &crate::Daemon, change: AccountChange) -> Result<(String, u64), String> {
        let (agents, remembered) = (daemon.agents(), daemon.remembered());
        let profile = matches!(change, AccountChange::AddProfile { .. });
        let rename = matches!(change, AccountChange::Rename { .. });
        let provider = matches!(change, AccountChange::SetProviderEnabled { .. });
        let id = self.keep(agents, change)?;
        #[cfg(unix)]
        if profile || provider || !self.preferences.listed(&id).is_empty() {
            self.preferences.refresh(daemon);
        }
        if profile {
            daemon.machines.register_profiles();
        }
        if provider {
            self.forget_provider(agents, &id);
            // A provider switched on is one a proxy may now be asked about, and one switched off is asked of no more.
            daemon.proxies().refresh();
        } else if !rename {
            agents.forget_models(&id);
            self.asking.afresh(&id, || self.forget_limits(&id));
        }
        agents.follow_commands(&self.list);
        // The agents that write are told again, as an account added or removed is one more or one fewer.
        let listed = self.list.send(ListChange::Accounts);
        Ok((id, listed.max(remembered.tell_writer())))
    }

    fn forget_provider(&self, agents: &Agents, kind: &str) {
        let held = self.lock();
        for account in held.accounts.iter().filter(|account| account.stored.provider == kind) {
            let id = &account.stored.id;
            agents.forget_models(id);
            self.asking.afresh(id, || self.forget_limits(id));
        }
    }

    /// The provider, the account that signs in, and the account itself, whose own variables its check runs with.
    /// Presets share the first account's login. Resolve both the home and its lock while the account is still
    /// known, so removing it cannot silently select the default home.
    pub(crate) fn login(&self, id: &str) -> Option<(String, LaunchSetup, LaunchSetup)> {
        let held = self.lock();
        let find = |name: &str| held.accounts.iter().find(|account| account.stored.id == name);
        let account = find(id)?;
        let provider = &account.stored.provider;
        let owner = if account.stored.home.is_some() { account } else { find(provider)? };
        owner.launching.enabled().then(|| (provider.clone(), owner.launching.clone(), account.launching.clone()))
    }

    pub(crate) fn signed_in(&self, agents: &Agents, provider: &str, home: Option<&Path>) {
        let held = self.lock();
        for account in &held.accounts {
            let stored = &account.stored;
            if stored.provider != provider || stored.home.as_deref() != home || !account.launching.enabled() {
                continue;
            }
            account.launching.login_changed.send_replace(());
            tokio::spawn(self.refresh_models(agents, stored.id.clone()));
            self.asking.afresh(&stored.id, || self.forget_limits(&stored.id));
        }
    }

    fn refresh_models(&self, agents: &Agents, id: String) -> impl Future<Output = bool> + Send + 'static + use<> {
        agents.forget_models(&id);
        let listed = agents.models(id.clone());
        let list = self.list.clone();
        async move {
            let offered = listed.await;
            let available = !matches!(offered, lithium_protocol::ModelList::Unavailable { .. });
            list.send(ListChange::Models(id, offered));
            available
        }
    }

    pub(crate) async fn refresh_providers(&self, daemon: &Arc<crate::Daemon>) -> Result<(Vec<String>, u64), String> {
        daemon.machines.standing().require_work()?;
        let _guard = self.refreshing.try_lock().map_err(|_| "A provider refresh is already running.")?;
        self.refresh(daemon.agents(), daemon.remembered(), true);
        // Not waited for: a proxy that is slow or gone would hold the accounts' own answers up.
        daemon.proxies().refresh();
        let mut models = tokio::task::JoinSet::new();
        for account in self.listed(daemon.agents()).into_iter().filter(|account| account.active()) {
            let refreshed = self.refresh_models(daemon.agents(), account.id);
            models.spawn(async move { (!refreshed.await).then(|| format!("{} models", account.name)) });
        }
        let (results, _) = tokio::join!(models.join_all(), crate::limits::poll(daemon, true));
        let mut unavailable: Vec<_> = results.into_iter().flatten().collect();
        for account in self.listed(daemon.agents()).into_iter().filter(|account| account.active()) {
            if matches!(account.limits, Limits::Unavailable) {
                unavailable.push(format!("{} usage", account.name));
            }
        }
        unavailable.sort();
        Ok((unavailable, self.list.count()))
    }

    fn refresh(&self, agents: &Agents, remembered: &Remembered, takes_work: bool) {
        let missing = missing_programs(agents, takes_work);
        let mut held = self.lock();
        let role_changed = std::mem::replace(&mut held.takes_work, takes_work) != takes_work;
        if !role_changed && missing == held.missing {
            return;
        }
        let before = std::mem::replace(&mut held.missing, missing);
        let mut changed = Vec::new();
        for (kind, _, setup) in agents.providers() {
            if role_changed || before.get(kind) != held.missing.get(kind) {
                held.apply(kind, setup);
                changed.push(kind);
            }
        }
        drop(held);
        for kind in changed {
            self.forget_provider(agents, kind);
        }
        self.list.send(ListChange::Accounts);
        remembered.tell_writer();
    }

    fn forget_limits(&self, name: &str) {
        if let Some(account) = self.running().get(name) {
            account.forget();
        }
    }

    fn keep(&self, agents: &Agents, change: AccountChange) -> Result<String, String> {
        let mut held = self.lock();
        let mut file = held.file();
        let (index, mut stored) = match &change {
            AccountChange::SetPreference { .. } => return Err("This machine cannot edit provider preferences.".into()),
            AccountChange::SetProviderEnabled { provider, enabled } => {
                let Some((kind, harness, setup)) = agents.providers().find(|(kind, ..)| kind == provider) else {
                    return Err(format!("unknown provider {provider}"));
                };
                if *enabled {
                    if !held.takes_work {
                        return Err("A controller cannot run providers.".to_owned());
                    }
                    let missing = harness.missing_programs();
                    if !missing.is_empty() {
                        return Err(format!("{} needs {} on the daemon's PATH.", harness.name, missing.join(", ")));
                    }
                    file.enabled_providers.insert(provider.clone());
                } else {
                    file.enabled_providers.remove(provider);
                }
                file.save(&self.path).map_err(|error| format!("the daemon cannot keep the change: {error}"))?;
                held.enabled = file.enabled_providers;
                if *enabled {
                    held.missing.remove(kind);
                }
                held.apply(kind, setup);
                return Ok(provider.clone());
            }
            AccountChange::Add { provider, name } | AccountChange::AddProfile { provider, name } => {
                let Some((kind, harness, _)) = agents.providers().find(|(kind, ..)| kind == provider) else {
                    return Err(format!("this daemon has no provider named \"{provider}\""));
                };
                if !harness.takes_arguments {
                    return Err(format!("{} has no launch arguments to save.", harness.name));
                }
                let isolated = matches!(change, AccountChange::AddProfile { .. });
                let name = held.named(name, kind, isolated, None)?;
                let (id, home) = if isolated {
                    if !matches!(kind, "claude" | "codex") || !held.takes_work || !held.enabled.contains(kind) {
                        return Err("Enable Claude Code or Codex on this machine before adding an account.".into());
                    }
                    // No later account or preset may take over a removed account's threads, even if its folder is gone.
                    let unique = SendId::new().map_err(|error| format!("Cannot name the account: {error}"))?;
                    (format!("{kind}-{unique}"), Some(create_profile(&held, kind, &name)?))
                } else {
                    let taken = |id: &str| held.accounts.iter().any(|account| account.stored.id == id);
                    let id = available_ids(kind, &name)?.find(|id| !taken(id)).ok_or("No preset id is available.")?;
                    (id, None)
                };
                let (arguments, variables) = (String::new(), Vec::new());
                (None, StoredAccount { id, provider: kind.to_owned(), name, arguments, home, variables })
            }
            AccountChange::Rename { account, .. }
            | AccountChange::Remove { account }
            | AccountChange::SetArguments { account, .. }
            | AccountChange::SetVariable { account, .. }
            | AccountChange::RemoveVariable { account, .. } => {
                let Some(index) = held.accounts.iter().position(|held| held.stored.id == *account) else {
                    return Err(format!("this daemon has no account \"{account}\""));
                };
                (Some(index), held.accounts[index].stored.clone())
            }
        };
        let Some((_, provider, first)) = agents.providers().find(|(kind, ..)| *kind == stored.provider) else {
            return Err(format!("this daemon has no provider named \"{}\"", stored.provider));
        };
        let mut removed = false;
        let variables = matches!(change, AccountChange::SetVariable { .. } | AccountChange::RemoveVariable { .. });
        // The secret the change keeps, and those it leaves without a variable. The file holds the change before any
        // is forgotten, so a change that fails leaves every value where it was.
        let (mut kept, mut dropped) = (None, Vec::new());
        match change {
            AccountChange::SetPreference { .. } | AccountChange::SetProviderEnabled { .. } => {
                unreachable!("handled before editing account records")
            }
            AccountChange::Add { .. } | AccountChange::AddProfile { .. } => {}
            AccountChange::Rename { name, .. } => {
                stored.name = held.named(&name, &stored.provider, stored.home.is_some(), Some(&stored.id))?;
            }
            AccountChange::Remove { .. } if stored.id == stored.provider => {
                return Err(format!("the first {} preset cannot be removed", provider.name));
            }
            AccountChange::Remove { .. } => {
                removed = true;
                dropped.extend(stored.variables.iter().filter_map(StoredVariable::secret));
            }
            AccountChange::SetArguments { .. } if !provider.takes_arguments => {
                return Err(format!("{} takes no launch arguments", provider.name));
            }
            AccountChange::SetArguments { arguments, .. } => stored.arguments = arguments.trim().to_owned(),
            AccountChange::SetVariable { .. } | AccountChange::RemoveVariable { .. } if !provider.takes_arguments => {
                return Err(format!("{} has no launch options", provider.name));
            }
            AccountChange::SetVariable { name, sensitive, value, .. } => {
                variable_named(&name, &stored, &provider.name)?;
                let value = value.0;
                if value.len() > LONGEST_VALUE {
                    return Err(format!("The value of {name} is longer than {LONGEST_VALUE} bytes."));
                }
                if value.contains('\0') {
                    return Err(format!("The value of {name} holds a NUL character, which no program can be given."));
                }
                let value = if sensitive {
                    let cannot = |error| format!("the daemon cannot keep the value of {name}: {error}");
                    let id = self.secrets.keep(&value).map_err(cannot)?;
                    kept = Some(id);
                    StoredValue::Secret(id)
                } else {
                    StoredValue::Value(value)
                };
                match stored.variables.iter_mut().find(|variable| variable.name == name) {
                    Some(variable) => {
                        dropped.extend(variable.secret());
                        variable.value = value;
                    }
                    None => stored.variables.push(StoredVariable { name, value }),
                }
            }
            AccountChange::RemoveVariable { name, .. } => {
                let Some(at) = stored.variables.iter().position(|variable| variable.name == name) else {
                    return Err(format!("{} has no variable named {name}", stored.name));
                };
                dropped.extend(stored.variables.remove(at).secret());
            }
        }
        let id = stored.id.clone();
        let accounts = &mut file.accounts;
        match (index, removed) {
            (Some(index), true) => drop(accounts.remove(index)),
            (Some(index), false) => accounts[index] = stored.clone(),
            (None, _) => accounts.push(stored.clone()),
        }
        if let Err(error) = file.save(&self.path) {
            if index.is_none()
                && let Some(home) = &stored.home
            {
                let _ = std::fs::remove_dir(home);
            }
            if let Some(id) = kept {
                let _ = self.secrets.forget(id);
            }
            return Err(format!("the daemon cannot keep the change: {error}"));
        }
        for id in dropped {
            if let Err(error) = self.secrets.forget(id) {
                eprintln!("lithiumd: cannot delete a saved value no variable uses any more: {error}");
            }
        }
        match (index, removed) {
            (Some(index), true) => {
                let account = held.accounts.remove(index);
                agents.remove(&id);
                if !account.stored.variables.is_empty() {
                    // A thread of it would otherwise go on with them, or without them on other credentials.
                    account.launching.forget_variables(format!(
                        "{0} was removed, and its variables with it. Add {0} again in Settings > Providers > Launch \
                         options to go on with its conversations.",
                        account.stored.name
                    ));
                }
                held.removed.insert(id.clone(), account.launching);
            }
            (Some(index), false) => {
                let account = &mut held.accounts[index];
                account.stored = stored;
                account.launch(&self.secrets);
                if variables {
                    // A program the account keeps open still has the variables it started with.
                    account.launching.login_changed.send_replace(());
                }
            }
            (None, _) => {
                let launching = held.removed.remove(&id).unwrap_or_else(|| first.another_account());
                let account = LoadedAccount { stored, launching };
                account.launch(&self.secrets);
                // A thread of an account removed under this id may keep a program open that started as that one said.
                account.launching.login_changed.send_replace(());
                agents.add(&id, &account.stored.provider, account.launching.clone());
                held.accounts.push(account);
            }
        }
        Ok(id)
    }

    fn lock(&self) -> MutexGuard<'_, Held> {
        // Nothing panics while the lock is held, so it is never poisoned.
        self.held.lock().expect("the accounts are consistent")
    }

    fn running(&self) -> MutexGuard<'_, HashMap<String, Account>> {
        // Nothing panics while the lock is held, so it is never poisoned.
        self.running.lock().expect("the accounts are consistent")
    }
}

fn missing_programs(agents: &Agents, takes_work: bool) -> HashMap<String, Vec<String>> {
    if !takes_work {
        return HashMap::new();
    }
    agents
        .providers()
        .filter_map(|(kind, provider, _)| {
            let missing = provider.missing_programs();
            (!missing.is_empty()).then(|| (kind.to_owned(), missing.into_iter().map(str::to_owned).collect()))
        })
        .collect()
}

/// A harness installed or removed while the daemon runs changes availability, never consent.
pub(crate) async fn detect(daemon: Arc<crate::Daemon>) {
    let mut standing = daemon.machines.follow_reachability();
    loop {
        let takes_work = standing.borrow_and_update().takes_work();
        daemon.accounts().refresh(daemon.agents(), daemon.remembered(), takes_work);
        #[cfg(unix)]
        if takes_work {
            let daemon = daemon.clone();
            let _ = tokio::task::spawn_blocking(move || daemon.accounts().preferences.refresh(&daemon)).await;
        }
        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_secs(10)), if takes_work => {}
            _ = standing.changed() => {}
        }
    }
}

fn create_profile(held: &Held, provider: &str, name: &str) -> Result<PathBuf, String> {
    let root = home().filter(|path| path.is_absolute()).ok_or("The daemon needs an absolute home folder.")?;
    let default =
        std::env::var_os(if provider == "codex" { "CODEX_HOME" } else { "CLAUDE_CONFIG_DIR" }).map(PathBuf::from);
    for candidate in available_ids(provider, name)? {
        let path = root.join(format!(".{}", candidate.replace('_', "-")));
        if default.as_ref() == Some(&path) || held.accounts.iter().any(|a| a.stored.home.as_ref() == Some(&path)) {
            continue;
        }
        match private_folder().create(&path) {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("Cannot create the account folder: {error}")),
        }
    }
    Err("No account folder is available.".into())
}

fn available_ids(provider: &str, name: &str) -> Result<impl Iterator<Item = String> + use<>, String> {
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
        return Err("An account name needs a letter or a digit.".into());
    }
    let base = format!("{provider}_{slug}");
    Ok(std::iter::once(base.clone()).chain((2..).map(move |suffix| {
        let suffix = format!("_{suffix}");
        format!("{}{suffix}", &base[..base.len().min(LONGEST_ID - suffix.len())])
    })))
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
