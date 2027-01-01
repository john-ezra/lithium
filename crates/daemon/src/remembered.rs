//! What the user chose for the threads they start and for the text written for them, kept over a restart.

use crate::agents::Agents;
use crate::store::Store;
use crate::thread::{ListChange, ListSender};
use lithium_protocol::{RememberedChoice, RuntimeMode, Selection, Writer};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tokio::sync::watch;

/// Each change is told to the list under the lock it is made under, so that the list hears the changes in the order
/// they were made, and the number each returns is the list's for that change.
pub(crate) struct Remembered {
    choices: RememberedChoices,
    writer: RememberedWriter,
    defaults: ThreadDefaults,
    list: ListSender,
}

impl Remembered {
    pub(crate) fn open(store: &Store, list: ListSender) -> Self {
        Self {
            choices: RememberedChoices::open(store.remembered().to_owned()),
            writer: RememberedWriter::open(store.writer().to_owned()),
            defaults: ThreadDefaults::open(store.defaults().to_owned()),
            list,
        }
    }

    /// By agent.
    pub(crate) fn choices(&self) -> BTreeMap<String, RememberedChoice> {
        self.choices.all()
    }

    /// The agent of the last message the user sent with a choice.
    pub(crate) fn last_agent(&self) -> Option<String> {
        self.choices.last()
    }

    /// `None` where nothing changed.
    pub(crate) fn remember(&self, agent: &str, selection: &Selection) -> Option<u64> {
        self.choices
            .take(agent, selection, |remembered| self.list.send(ListChange::Remembered(agent.to_owned(), remembered)))
    }

    pub(crate) fn follow_defaults(&self) -> watch::Receiver<DefaultsFile> {
        self.defaults.held.subscribe()
    }

    /// The list's number that holds the mode, the one it is now at where nothing changed. The agent last used is told
    /// with it, read under its own lock, which a choice remembered meanwhile holds as it is told.
    pub(crate) fn set_default_mode(&self, mode: RuntimeMode) -> Result<u64, String> {
        let tell = |_| {
            let choices = self.choices.lock();
            self.list.send(ListChange::NewThreads(mode, choices.last.clone()))
        };
        Ok(self.defaults.set(|held| held.mode = mode, tell)?.unwrap_or_else(|| self.list.count()))
    }

    /// Off unless the user says otherwise, as fast mode uses up an account's limits sooner.
    pub(crate) fn agents_start_fast(&self) -> bool {
        self.defaults.held.borrow().agents_start_fast
    }

    /// The list's number that holds it, the one it is now at where nothing changed.
    pub(crate) fn let_agents_start_fast(&self, allowed: bool) -> Result<u64, String> {
        self.set_agent_settings(|held| held.agents_start_fast = allowed)
    }

    pub(crate) fn set_keep_awake(&self, enabled: bool) -> Result<u64, String> {
        if self.defaults.held.borrow().offered_keep_awake().is_none() {
            return Err("Keeping this machine awake is unavailable.".into());
        }
        self.set_agent_settings(|held| held.keep_awake = enabled)
    }

    pub(crate) fn remove_worktrees_on_archive(&self) -> bool {
        self.defaults.held.borrow().remove_worktrees_on_archive
    }

    pub(crate) fn set_remove_worktrees_on_archive(&self, enabled: bool) -> Result<u64, String> {
        self.set_agent_settings(|held| held.remove_worktrees_on_archive = enabled)
    }

    fn set_agent_settings(&self, change: impl FnOnce(&mut DefaultsFile)) -> Result<u64, String> {
        let tell = |held: DefaultsFile| {
            self.list.send(ListChange::AgentSettings {
                agents_start_fast: held.agents_start_fast,
                keep_awake: held.offered_keep_awake(),
                remove_worktrees_on_archive: held.remove_worktrees_on_archive,
            })
        };
        Ok(self.defaults.set(change, tell)?.unwrap_or_else(|| self.list.count()))
    }

    pub(crate) fn writer(&self) -> Option<Writer> {
        self.writer.get()
    }

    /// The list's number that holds the writer, the one it is now at where nothing changed.
    pub(crate) fn set_writer(&self, writer: Option<Writer>, agents: &Agents) -> Result<u64, String> {
        if let Some(chosen) = &writer
            && !agents.writes(&chosen.agent)
        {
            return Err(format!("{} does not write", chosen.agent));
        }
        let set = self.writer.set(writer.clone(), || self.list.send(ListChange::Writer(writer)))?;
        Ok(set.unwrap_or_else(|| self.list.count()))
    }

    /// As the agents that write change.
    pub(crate) fn tell_writer(&self) -> u64 {
        let writer = self.writer.lock();
        self.list.send(ListChange::Writer(writer.clone()))
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct RememberedFile {
    agents: BTreeMap<String, RememberedChoice>,
    /// The agent of the last message the user sent with a choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last: Option<String>,
}

/// For a file kept before it named the agent last used, read as naming none.
#[derive(Deserialize)]
#[serde(untagged)]
enum Read {
    Held(RememberedFile),
    Agents(BTreeMap<String, RememberedChoice>),
}

struct RememberedChoices {
    path: PathBuf,
    held: Mutex<RememberedFile>,
}

impl RememberedChoices {
    /// A file that cannot be read is taken as remembering nothing, and the next choice sent replaces it.
    fn open(path: PathBuf) -> Self {
        let held = match read(&path, "the choices remembered for new threads") {
            Some(Read::Held(held)) => held,
            Some(Read::Agents(agents)) => RememberedFile { agents, last: None },
            None => RememberedFile::default(),
        };
        Self { path, held: Mutex::new(held) }
    }

    fn all(&self) -> BTreeMap<String, RememberedChoice> {
        self.lock().agents.clone()
    }

    fn last(&self) -> Option<String> {
        self.lock().last.clone()
    }

    /// `tell` is told what is remembered of the agent now, under the lock.
    fn take(&self, agent: &str, selection: &Selection, tell: impl FnOnce(RememberedChoice) -> u64) -> Option<u64> {
        let mut held = self.lock();
        let taken = held.agents.entry(agent.to_owned()).or_default().take(selection);
        if !taken && held.last.as_deref() == Some(agent) {
            return None;
        }
        held.last = Some(agent.to_owned());
        let bytes = serde_json::to_vec(&*held).expect("what is remembered is JSON");
        if let Err(error) = crate::store::replace(&self.path, &bytes) {
            eprintln!("lithiumd: the choices remembered for new threads cannot be kept: {error}");
        }
        Some(tell(held.agents.get(agent).cloned()?))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, RememberedFile> {
        self.held.lock().expect("what is remembered is consistent")
    }
}

struct ThreadDefaults {
    path: PathBuf,
    writing: Mutex<()>,
    held: watch::Sender<DefaultsFile>,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct DefaultsFile {
    pub(crate) mode: RuntimeMode,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(crate) agents_start_fast: bool,
    pub(crate) keep_awake: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(crate) remove_worktrees_on_archive: bool,
}

impl Default for DefaultsFile {
    fn default() -> Self {
        Self {
            mode: RuntimeMode::default(),
            agents_start_fast: false,
            keep_awake: true,
            remove_worktrees_on_archive: false,
        }
    }
}

impl DefaultsFile {
    pub(crate) fn offered_keep_awake(self) -> Option<bool> {
        cfg!(any(target_os = "linux", target_os = "macos")).then_some(self.keep_awake)
    }
}

impl ThreadDefaults {
    fn open(path: PathBuf) -> Self {
        let held = read(&path, "the thread settings").unwrap_or_default();
        Self { path, writing: Mutex::new(()), held: watch::Sender::new(held) }
    }

    /// An app finishes setup on a successful reply. Publish a change only once it can survive a restart.
    fn set(
        &self,
        change: impl FnOnce(&mut DefaultsFile),
        tell: impl FnOnce(DefaultsFile) -> u64,
    ) -> Result<Option<u64>, String> {
        let _writing = self.writing.lock().expect("the thread settings are consistent");
        let held = *self.held.borrow();
        let mut next = held;
        change(&mut next);
        if next == held {
            return Ok(None);
        }
        let bytes = serde_json::to_vec(&next).expect("the thread settings are JSON");
        crate::store::replace(&self.path, &bytes)
            .map_err(|error| format!("Could not save thread settings: {error}"))?;
        self.held.send_replace(next);
        Ok(Some(tell(next)))
    }
}

fn read<T: DeserializeOwned>(path: &Path, what: &str) -> Option<T> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .inspect_err(|_| eprintln!("lithiumd: cannot read {what}, which the daemon takes as unset"))
            .ok(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            eprintln!("lithiumd: cannot read {what}, which the daemon takes as unset: {error}");
            None
        }
    }
}

struct RememberedWriter {
    path: PathBuf,
    writer: Mutex<Option<Writer>>,
}

impl RememberedWriter {
    /// A file that cannot be read is replaced by the next choice.
    fn open(path: PathBuf) -> Self {
        let writer = read(&path, "who writes text for the user").flatten();
        Self { path, writer: Mutex::new(writer) }
    }

    fn get(&self) -> Option<Writer> {
        self.lock().clone()
    }

    /// Only announce a reset once a restart can no longer restore the old recipient.
    fn set(&self, writer: Option<Writer>, tell: impl FnOnce() -> u64) -> Result<Option<u64>, String> {
        let mut held = self.lock();
        if *held == writer {
            return Ok(None);
        }
        let bytes = serde_json::to_vec(&writer).expect("who writes is JSON");
        crate::store::replace(&self.path, &bytes)
            .map_err(|error| format!("Could not save the text generation model: {error}"))?;
        *held = writer;
        Ok(Some(tell()))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Writer>> {
        self.writer.lock().expect("who writes is consistent")
    }
}
