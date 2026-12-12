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

/// Each change is told to the list under the lock it is made under, so that the list hears the changes in the order
/// they were made, and the number each returns is the list's for that change.
pub(crate) struct Remembered {
    choices: RememberedChoices,
    writer: Kept<Writer>,
    mode: Kept<ModeFile>,
    list: ListSender,
}

impl Remembered {
    pub(crate) fn open(store: &Store, list: ListSender) -> Self {
        Self {
            choices: RememberedChoices::open(store.remembered().to_owned()),
            writer: Kept::open(store.writer().to_owned(), "who writes text for the user"),
            mode: Kept::open(store.defaults().to_owned(), "the permission mode for new threads"),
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

    /// For new threads.
    pub(crate) fn default_mode(&self) -> RuntimeMode {
        self.mode.get().mode
    }

    /// The list's number that holds the mode, the one it is now at where nothing changed. The agent last used is told
    /// with it, read under its own lock, which a choice remembered meanwhile holds as it is told.
    pub(crate) fn set_default_mode(&self, mode: RuntimeMode) -> u64 {
        let set = self.mode.set(ModeFile { mode }, || {
            let choices = self.choices.lock();
            self.list.send(ListChange::NewThreads(mode, choices.last.clone()))
        });
        set.unwrap_or_else(|| self.list.count())
    }

    /// Who writes text for the user.
    pub(crate) fn writer(&self) -> Writer {
        self.writer.get()
    }

    /// The list's number that holds the writer, the one it is now at where nothing changed. `None` where its agent
    /// writes nothing, which is not taken.
    pub(crate) fn set_writer(&self, writer: Writer, agents: &Agents) -> Option<u64> {
        if !agents.writes(&writer.agent) {
            return None;
        }
        let set = self.writer.set(writer.clone(), || self.list.send(ListChange::Writer(writer)));
        Some(set.unwrap_or_else(|| self.list.count()))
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

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct ModeFile {
    #[serde(default)]
    mode: RuntimeMode,
}

struct Kept<T> {
    path: PathBuf,
    what: &'static str,
    held: Mutex<T>,
}

impl<T: Clone + Default + PartialEq + Serialize + DeserializeOwned> Kept<T> {
    fn open(path: PathBuf, what: &'static str) -> Self {
        let value = read(&path, what).unwrap_or_default();
        Self { path, what, held: Mutex::new(value) }
    }

    fn get(&self) -> T {
        self.lock().clone()
    }

    fn set(&self, value: T, tell: impl FnOnce() -> u64) -> Option<u64> {
        let mut held = self.lock();
        if *held == value {
            return None;
        }
        let bytes = serde_json::to_vec(&value).expect("what is remembered is JSON");
        if let Err(error) = crate::store::replace(&self.path, &bytes) {
            eprintln!("lithiumd: {} cannot be kept: {error}", self.what);
        }
        *held = value;
        Some(tell())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, T> {
        self.held.lock().expect("what is remembered is consistent")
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
