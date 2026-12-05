use lithium_protocol::{RememberedChoice, RuntimeMode, Selection, Writer};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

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

pub(crate) struct RememberedChoices {
    path: PathBuf,
    held: Mutex<RememberedFile>,
}

impl RememberedChoices {
    /// A file that cannot be read is taken as remembering nothing, and the next choice sent replaces it.
    pub(crate) fn open(path: PathBuf) -> Self {
        let held = match read(&path, "the choices remembered for new threads") {
            Some(Read::Held(held)) => held,
            Some(Read::Agents(agents)) => RememberedFile { agents, last: None },
            None => RememberedFile::default(),
        };
        Self { path, held: Mutex::new(held) }
    }

    pub(crate) fn all(&self) -> BTreeMap<String, RememberedChoice> {
        self.lock().agents.clone()
    }

    pub(crate) fn last(&self) -> Option<String> {
        self.lock().last.clone()
    }

    pub(crate) fn take(&self, agent: &str, selection: &Selection) -> Option<RememberedChoice> {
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

pub(crate) struct DefaultMode {
    path: PathBuf,
    mode: Mutex<RuntimeMode>,
}

#[derive(Default, Serialize, Deserialize)]
struct ModeFile {
    #[serde(default)]
    mode: RuntimeMode,
}

impl DefaultMode {
    pub(crate) fn open(path: PathBuf) -> Self {
        let ModeFile { mode } = read(&path, "the permission mode for new threads").unwrap_or_default();
        Self { path, mode: Mutex::new(mode) }
    }

    pub(crate) fn get(&self) -> RuntimeMode {
        *self.mode.lock().expect("the default mode is consistent")
    }

    /// Where the file cannot keep it, the daemon holds it until it stops.
    pub(crate) fn set(&self, mode: RuntimeMode) -> bool {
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

pub(crate) struct RememberedWriter {
    path: PathBuf,
    writer: Mutex<Writer>,
}

impl RememberedWriter {
    /// A file that cannot be read is replaced by the next choice.
    pub(crate) fn open(path: PathBuf) -> Self {
        let writer = read(&path, "who writes text for the user").unwrap_or_default();
        Self { path, writer: Mutex::new(writer) }
    }

    pub(crate) fn get(&self) -> Writer {
        self.lock().clone()
    }

    pub(crate) fn set(&self, writer: Writer) -> bool {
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
