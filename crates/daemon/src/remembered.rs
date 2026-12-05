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

/// Each change is told to the list.
pub(crate) struct Remembered {
    choices: RememberedChoices,
    writer: RememberedWriter,
    mode: DefaultMode,
    list: ListSender,
}

impl Remembered {
    pub(crate) fn open(store: &Store, list: ListSender) -> Self {
        Self {
            choices: RememberedChoices::open(store.remembered().to_owned()),
            writer: RememberedWriter::open(store.writer().to_owned()),
            mode: DefaultMode::open(store.defaults().to_owned()),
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

    pub(crate) fn remember(&self, agent: &str, selection: &Selection) {
        if let Some(remembered) = self.choices.take(agent, selection) {
            // Fails only where no one follows the list.
            let _ = self.list.send(ListChange::Remembered(agent.to_owned(), remembered));
        }
    }

    /// For new threads.
    pub(crate) fn default_mode(&self) -> RuntimeMode {
        self.mode.get()
    }

    pub(crate) fn set_default_mode(&self, mode: RuntimeMode) {
        if self.mode.set(mode) {
            // Fails only where no one follows the list.
            let _ = self.list.send(ListChange::NewThreads(mode, self.choices.last()));
        }
    }

    /// Who writes text for the user.
    pub(crate) fn writer(&self) -> Writer {
        self.writer.get()
    }

    /// One whose agent writes nothing is not taken.
    pub(crate) fn set_writer(&self, writer: Writer, agents: &Agents) {
        if agents.writes(&writer.agent) && self.writer.set(writer.clone()) {
            // Fails only where no one follows the list.
            let _ = self.list.send(ListChange::Writer(writer));
        }
    }

    /// As the agents that write change.
    pub(crate) fn tell_writer(&self) {
        // Fails only where no one follows the list.
        let _ = self.list.send(ListChange::Writer(self.writer.get()));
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

    fn take(&self, agent: &str, selection: &Selection) -> Option<RememberedChoice> {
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
        held.agents.get(agent).cloned()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, RememberedFile> {
        self.held.lock().expect("what is remembered is consistent")
    }
}

struct DefaultMode {
    path: PathBuf,
    mode: Mutex<RuntimeMode>,
}

#[derive(Default, Serialize, Deserialize)]
struct ModeFile {
    #[serde(default)]
    mode: RuntimeMode,
}

impl DefaultMode {
    fn open(path: PathBuf) -> Self {
        let ModeFile { mode } = read(&path, "the permission mode for new threads").unwrap_or_default();
        Self { path, mode: Mutex::new(mode) }
    }

    fn get(&self) -> RuntimeMode {
        *self.mode.lock().expect("the default mode is consistent")
    }

    /// Where the file cannot keep it, the daemon holds it until it stops.
    fn set(&self, mode: RuntimeMode) -> bool {
        let mut held = self.mode.lock().expect("the default mode is consistent");
        if *held == mode {
            return false;
        }
        *held = mode;
        let bytes = serde_json::to_vec(&ModeFile { mode }).expect("the default mode is JSON");
        if let Err(error) = crate::store::replace(&self.path, &bytes) {
            eprintln!("lithiumd: the permission mode for new threads cannot be kept: {error}");
        }
        true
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
    writer: Mutex<Writer>,
}

impl RememberedWriter {
    /// A file that cannot be read is replaced by the next choice.
    fn open(path: PathBuf) -> Self {
        let writer = read(&path, "who writes text for the user").unwrap_or_default();
        Self { path, writer: Mutex::new(writer) }
    }

    fn get(&self) -> Writer {
        self.lock().clone()
    }

    fn set(&self, writer: Writer) -> bool {
        let mut held = self.lock();
        if *held == writer {
            return false;
        }
        let bytes = serde_json::to_vec(&writer).expect("who writes is JSON");
        if let Err(error) = crate::store::replace(&self.path, &bytes) {
            eprintln!("lithiumd: who writes text for the user cannot be kept: {error}");
        }
        *held = writer;
        true
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Writer> {
        self.writer.lock().expect("who writes is consistent")
    }
}
