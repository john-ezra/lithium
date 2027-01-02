//! The key leaves the daemon only for Linear and members with full access over encrypted group connections. It never
//! reaches a client, the log, a thread's file, or what an agent is told. Its file, `linear.json` in the state
//! directory, is readable only by the user, and is written whole beside itself and renamed into place. Linear is
//! reached only when a client or an agent asks something of it, never by the daemon itself.

mod api;
mod asked;
pub(crate) mod issues;
pub(crate) mod planning;
pub(crate) mod projects;

pub(crate) use asked::answer;

pub(crate) use api::{Api, Reason, Refusal};

use crate::projects::now;
use lithium_protocol::machines::{RECOVERED_REMOVAL, latest_group_time};
use lithium_protocol::{Binding, LinearStatus, ProjectId, Team};
use lithium_protocol::{Project, SendId};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const ENDPOINT: &str = "https://api.linear.app/graphql";

const FORMAT: &str = "lithium-linear";
const VERSION: u32 = 3;
const LEGACY: u64 = 1;
const CONFLICT: u64 = 2;

const LONGEST_KEY: usize = 4_096;

const ANSWERED_WITHIN: Duration = Duration::from_secs(60);

pub(crate) struct Linear {
    file: PathBuf,
    endpoint: String,
    agent: ureq::Agent,
    allowed: AtomicBool,
    /// Held while the file is read to be changed and written, so that no change is lost to another made meanwhile.
    writing: Mutex<()>,
}

#[derive(Clone, Serialize, Deserialize)]
struct LinearFile {
    format: String,
    version: u32,
    #[serde(flatten)]
    shared: Shared,
    // Before project identities, folders without a remote stored a local selection here.
    projects: Vec<Binding>,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Shared {
    #[serde(default)]
    stamp: u64,
    // Changes when team selections are cleared, even if a member misses the disconnect itself.
    #[serde(default)]
    reset: u64,
    key: Option<String>,
    workspace: Option<String>,
    #[serde(default)]
    repositories: BTreeMap<String, Choice>,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct Choice {
    stamp: u64,
    teams: Vec<String>,
}

fn next(stamp: u64) -> u64 {
    now().max(stamp.saturating_add(1))
}

impl Shared {
    fn valid_timestamps(&self) -> bool {
        let latest = latest_group_time().as_millis();
        [self.stamp, self.reset]
            .into_iter()
            .chain(self.repositories.values().map(|choice| choice.stamp))
            .all(|stamp| u128::from(stamp) <= latest)
    }

    // Earlier daemons could persist impossible times. Leave a suspect key inactive like a legacy
    // conflict, and keep a disconnect or a cleared selection ahead of stale copies.
    fn repair_timestamps(&mut self) {
        let latest = latest_group_time().as_millis();
        let removed = RECOVERED_REMOVAL.as_millis() as u64;
        if u128::from(self.stamp) > latest {
            self.stamp = if self.key.is_none() { removed } else { CONFLICT };
        }
        if u128::from(self.reset) > latest {
            self.reset = self.stamp;
        }
        for choice in self.repositories.values_mut() {
            if u128::from(choice.stamp) > latest {
                choice.stamp = if choice.teams.is_empty() { removed } else { LEGACY };
            }
        }
    }

    fn generation(&self) -> (u64, bool, &Option<String>) {
        (self.stamp, self.key.is_none(), &self.key)
    }

    fn same_choices(&self, other: &Self) -> bool {
        self.reset == other.reset
            && (self.key == other.key || (self.workspace.is_some() && self.workspace == other.workspace))
    }

    fn merge(&mut self, mut other: Self) {
        // Different credentials predating group sync have no ordering. Require a deliberate
        // connection instead of silently choosing an account for writes.
        if self.stamp == LEGACY && other.stamp == LEGACY && self.key != other.key {
            *self = Self { stamp: CONFLICT, ..Self::default() };
            return;
        }
        if other.generation() > self.generation() {
            std::mem::swap(self, &mut other);
        }
        // A rotation within a workspace preserves concurrent edits. A disconnect or change
        // of workspace starts fresh, even if a member was away for the entire transition.
        if self.same_choices(&other) {
            for (repository, choice) in other.repositories {
                let held = self.repositories.entry(repository).or_insert_with(|| choice.clone());
                if choice > *held {
                    *held = choice;
                }
            }
        }
    }
}

impl LinearFile {
    fn bindings(&self, projects: &[Project]) -> Vec<Binding> {
        let mut bindings = Vec::new();
        for entry in projects {
            let project = entry.id;
            let teams =
                entry.identity.and_then(|id| self.shared.repositories.get(&id.to_string())).map(|choice| &choice.teams);
            if let Some(teams) = teams.filter(|teams| !teams.is_empty()) {
                bindings.push(Binding { project, teams: teams.clone() });
            }
        }
        bindings
    }

    fn replace(&mut self, shared: Shared) {
        // Keep each old configuration private and inactive until the user chooses a key.
        if shared.stamp == CONFLICT {
            self.shared.stamp = CONFLICT;
            return;
        }
        if shared.key.is_none() || !self.shared.same_choices(&shared) {
            self.projects.clear();
        }
        self.shared = shared;
    }
}

pub(crate) struct LinearConnection {
    pub key: String,
    pub bindings: Vec<Binding>,
}

impl LinearConnection {
    /// The first is where a new issue is filed.
    pub(crate) fn teams_of(&self, project: ProjectId) -> &[String] {
        self.bindings.iter().find(|binding| binding.project == project).map_or(&[], |binding| &binding.teams)
    }
}

impl Linear {
    pub(crate) fn new(file: PathBuf, endpoint: String) -> Self {
        // A refusal is read for what Linear says in it, which a status taken for an error would hide. A redirect is
        // not followed, since it could name another host, and so is answered as the status it is, a failed call.
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .timeout_global(Some(ANSWERED_WITHIN))
            .build();
        Self {
            file,
            endpoint,
            agent: ureq::Agent::new_with_config(config),
            allowed: AtomicBool::new(true),
            writing: Mutex::new(()),
        }
    }

    pub(crate) fn set_allowed(&self, allowed: bool) -> bool {
        self.allowed.swap(allowed, Ordering::AcqRel) != allowed
    }

    fn require_access(&self) -> Result<(), String> {
        self.allowed
            .load(Ordering::Acquire)
            .then_some(())
            .ok_or_else(|| "Use Linear on a machine with full access to the group. The parent supplies issue context to a machine with limited access.".to_owned())
    }

    fn read(&self) -> Result<LinearFile, String> {
        let unreadable = || "The stored credential could not be read.".to_owned();
        let bytes = match std::fs::read(&self.file) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(LinearFile {
                    format: FORMAT.to_owned(),
                    version: VERSION,
                    shared: Shared::default(),
                    projects: Vec::new(),
                });
            }
            Err(_) => return Err(unreadable()),
            Ok(bytes) => bytes,
        };
        let mut kept: LinearFile = serde_json::from_slice(&bytes).map_err(|_| unreadable())?;
        if kept.format != FORMAT || !matches!(kept.version, 1..=VERSION) {
            return Err(unreadable());
        }
        kept.shared.repair_timestamps();
        Ok(kept)
    }

    fn write(&self, kept: &LinearFile) -> Result<(), String> {
        if !kept.shared.valid_timestamps() {
            return Err("The Linear change is too far ahead of this machine's clock.".to_owned());
        }
        crate::store::replace(&self.file, &lithium_protocol::encode(kept))
            .map_err(|_| "The credential could not be stored.".to_owned())
    }

    /// Run before the first exchange. A pre-group connection ranks below every explicit group change.
    pub(crate) async fn upgrade(&self, daemon: &crate::daemon::Daemon) -> Result<(), String> {
        let mut kept = self.read()?;
        if kept.version == VERSION {
            return Ok(());
        }
        if kept.version == 1 {
            kept.shared.stamp = LEGACY;
            kept.shared.reset = LEGACY;
        }
        kept.version = VERSION;
        let mut choices = BTreeMap::new();
        for binding in std::mem::take(&mut kept.projects) {
            if let Some(identity) = daemon.project(binding.project).and_then(|p| p.identity) {
                choices.insert(identity.to_string(), Choice { stamp: LEGACY, teams: binding.teams });
            }
        }
        if !kept.shared.repositories.is_empty() {
            for entry in daemon.projects().repositories(daemon.git()).await {
                let Some(identity) = daemon.project(entry.project).and_then(|p| p.identity) else { continue };
                if let Some(choice) = entry.repository.and_then(|remote| kept.shared.repositories.get(&remote)) {
                    choices.insert(identity.to_string(), choice.clone());
                }
            }
        }
        kept.shared.repositories.extend(choices);
        self.write(&kept)
    }

    /// A folder with choices of its own has joined a project. Keep the newer choice as for any other exchange.
    pub(crate) fn adopt(&self, changes: &[(SendId, SendId)]) -> Result<bool, String> {
        let _writing = self.writing.lock().expect("the file's writer is consistent");
        let mut kept = self.read()?;
        let mut changed = false;
        for (previous, identity) in changes {
            let Some(choice) = kept.shared.repositories.get(&previous.to_string()).cloned() else { continue };
            if kept.shared.repositories.get(&identity.to_string()).is_none_or(|held| *held < choice) {
                kept.shared.repositories.insert(identity.to_string(), choice);
                changed = true;
            }
        }
        if changed {
            self.write(&kept)?;
        }
        Ok(changed)
    }

    pub(crate) fn key_generation(&self) -> Option<u64> {
        let shared = self.read().ok()?.shared;
        shared.key.map(|_| shared.stamp)
    }

    pub(crate) fn shared(&self) -> Result<Shared, String> {
        let shared = self.read()?.shared;
        if shared.stamp == CONFLICT {
            return Ok(Shared { stamp: CONFLICT, ..Shared::default() });
        }
        Ok(shared)
    }

    pub(crate) fn merge(&self, other: Shared) -> Result<bool, String> {
        if !other.valid_timestamps() {
            return Ok(false);
        }
        let _writing = self.writing.lock().expect("the file's writer is consistent");
        let mut kept = self.read()?;
        if kept.shared.stamp == CONFLICT && other.stamp <= CONFLICT {
            return Ok(false);
        }
        let mut shared = kept.shared.clone();
        shared.merge(other);
        if shared == kept.shared {
            return Ok(false);
        }
        kept.replace(shared);
        self.write(&kept)?;
        Ok(true)
    }

    pub(crate) fn connected(&self, projects: &[Project]) -> Result<LinearConnection, Refusal> {
        self.require_access().map_err(|detail| Refusal { reason: Reason::Unauthenticated, detail })?;
        let kept = self.read().map_err(Refusal::failed)?;
        if kept.shared.stamp == CONFLICT {
            return Err(Refusal::failed(
                "Paired machines had different Linear keys. Connect the group with the key to use.".to_owned(),
            ));
        }
        let bindings = kept.bindings(projects);
        let key = kept.shared.key.ok_or_else(|| Refusal {
            reason: Reason::Unauthenticated,
            detail: "Linear is not connected.".to_owned(),
        })?;
        Ok(LinearConnection { key, bindings })
    }

    pub(crate) fn api<'a>(&'a self, key: &'a str) -> Api<'a> {
        Api { agent: &self.agent, endpoint: &self.endpoint, key }
    }

    pub(crate) async fn run<T: Send + 'static>(
        self: &Arc<Self>,
        call: impl FnOnce(&Linear) -> T + Send + 'static,
    ) -> Result<T, String> {
        let linear = self.clone();
        tokio::task::spawn_blocking(move || call(&linear))
            .await
            .map_err(|_| "the daemon failed in asking Linear".to_owned())
    }

    /// Asks Linear who the key is.
    pub(crate) fn status(&self, projects: &[Project]) -> LinearStatus {
        if let Err(detail) = self.require_access() {
            return LinearStatus { detail: Some(detail), ..LinearStatus::default() };
        }
        let connected = match self.connected(projects) {
            Ok(connected) => connected,
            Err(refusal) if refusal.reason == Reason::Unauthenticated => return LinearStatus::default(),
            Err(refusal) => {
                return LinearStatus { connected: true, detail: Some(refusal.detail), ..LinearStatus::default() };
            }
        };
        let mut status = match self.api(&connected.key).viewer() {
            Ok(viewer) => probed(&viewer),
            Err(refusal) => LinearStatus { connected: true, detail: Some(refusal.detail), ..LinearStatus::default() },
        };
        status.bindings = connected.bindings;
        status
    }

    pub(crate) fn connect(&self, key: &str, projects: &[Project]) -> Result<LinearStatus, String> {
        self.require_access()?;
        let key = key.trim();
        if key.is_empty() || key.chars().count() > LONGEST_KEY {
            return Err("A personal API key is needed.".to_owned());
        }
        let mut status = probed(&self.api(key).viewer().map_err(|refusal| refusal.detail)?);
        let previous = self.shared()?;
        let legacy_workspace = if previous.stamp == LEGACY && previous.key.as_deref() != Some(key) {
            previous
                .key
                .as_deref()
                .and_then(|old| self.api(old).viewer().ok())
                .and_then(|viewer| probed(&viewer).workspace)
        } else {
            None
        };
        let _writing = self.writing.lock().expect("the file's writer is consistent");
        self.require_access()?;
        let mut kept = self.read()?;
        if kept.shared.generation() == previous.generation() && legacy_workspace.is_some() {
            kept.shared.workspace = legacy_workspace;
        }
        let mut shared = Shared {
            stamp: next(kept.shared.stamp),
            key: Some(key.to_owned()),
            workspace: status.workspace.clone(),
            ..Shared::default()
        };
        if shared.key == kept.shared.key || (shared.workspace.is_some() && shared.workspace == kept.shared.workspace) {
            shared.reset = kept.shared.reset;
            shared.repositories = std::mem::take(&mut kept.shared.repositories);
        } else {
            shared.reset = shared.stamp;
        }
        kept.replace(shared);
        self.write(&kept)?;
        status.bindings = kept.bindings(projects);
        Ok(status)
    }

    pub(crate) fn disconnect(&self) -> Result<LinearStatus, String> {
        self.require_access()?;
        let _writing = self.writing.lock().expect("the file's writer is consistent");
        let mut kept = self.read()?;
        kept.replace(Shared { stamp: next(kept.shared.stamp), ..Shared::default() });
        self.write(&kept)?;
        Ok(LinearStatus::default())
    }

    pub(crate) fn bind(&self, entry: &Project, teams: Vec<String>) -> Result<(), String> {
        self.require_access()?;
        let identity = entry.identity.ok_or("This project has no identity.")?.to_string();
        let _writing = self.writing.lock().expect("the file's writer is consistent");
        let mut kept = self.read()?;
        if kept.shared.key.is_none() || kept.shared.stamp == CONFLICT {
            return Err("Linear is not connected.".to_owned());
        }
        let mut keys: Vec<String> = Vec::new();
        for team in teams.iter().map(|team| team.trim().to_uppercase()).filter(|team| !team.is_empty()) {
            if !keys.contains(&team) {
                keys.push(team);
            }
        }
        let choices = &mut kept.shared.repositories;
        let stamp = next(choices.get(&identity).map_or(0, |choice| choice.stamp));
        choices.insert(identity, Choice { stamp, teams: keys });
        self.write(&kept).map_err(|_| "The project binding could not be saved.".to_owned())
    }
}

fn probed(viewer: &Value) -> LinearStatus {
    let teams = viewer["teams"]["nodes"].as_array().map(Vec::as_slice).unwrap_or_default();
    LinearStatus {
        connected: true,
        account: Some(issues::user_name(&viewer["viewer"])),
        workspace: viewer["organization"]["urlKey"].as_str().map(str::to_owned),
        detail: None,
        teams: teams
            .iter()
            .filter_map(|team| {
                Some(Team { key: team["key"].as_str()?.to_owned(), name: team["name"].as_str()?.to_owned() })
            })
            .collect(),
        bindings: Vec::new(),
    }
}

#[test]
fn an_impossible_group_time_cannot_replace_the_active_linear_account() {
    let directory = crate::store::tests::TestDirectory::new();
    let linear = Linear::new(directory.beside("linear.json"), ENDPOINT.into());
    let connection = |stamp, key: &str| Shared { stamp, key: Some(key.into()), ..Shared::default() };
    linear.merge(connection(now(), "original")).unwrap();
    linear.merge(connection(u64::MAX, "other")).unwrap();
    assert!(linear.connected(&[]).is_ok_and(|account| account.key == "original"));
}
