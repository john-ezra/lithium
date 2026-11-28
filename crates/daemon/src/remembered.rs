//! What new threads start on where their project's own defaults say nothing, each kept in a file of the state
//! directory: what the daemon remembers of the user's choices on each agent, and the agent last used, as T3 Code keeps
//! its remembered model, options, and provider for new threads in its client's storage, kept by agent alone, since a
//! project's own defaults go on the project's record; and the permission mode new threads start in, as T3 Code's
//! setting for new threads, which its server keeps.

use nullcode_protocol::{Remembered, RuntimeMode, Selection, Writer};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// What the file of what is remembered holds.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Held {
    /// By the agent's name.
    agents: BTreeMap<String, Remembered>,
    /// The agent of the last message the user sent with a choice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last: Option<String>,
}

/// The file of what is remembered as it was before it named the agent last used, which is read as naming none.
#[derive(Deserialize)]
#[serde(untagged)]
enum Read {
    Held(Held),
    Agents(BTreeMap<String, Remembered>),
}

pub(crate) struct Remembering {
    path: PathBuf,
    held: Mutex<Held>,
}

impl Remembering {
    /// What the file at `path` remembers, or nothing if it is not there. A file that cannot be read is said on
    /// stderr and taken as remembering nothing, and the next choice sent replaces it.
    pub(crate) fn open(path: PathBuf) -> Self {
        let held = match read(&path, "the choices remembered for new threads") {
            Some(Read::Held(held)) => held,
            Some(Read::Agents(agents)) => Held { agents, last: None },
            None => Held::default(),
        };
        Self { path, held: Mutex::new(held) }
    }

    /// Everything remembered, by the agent's name.
    pub(crate) fn all(&self) -> BTreeMap<String, Remembered> {
        self.lock().agents.clone()
    }

    /// The agent of the last message the user sent with a choice, if any is remembered.
    pub(crate) fn last(&self) -> Option<String> {
        self.lock().last.clone()
    }

    /// Takes `selection` as what the user last sent, on the agent named `agent`, and gives what is now remembered of
    /// the agent if that changed it or the agent last used, once it is on disk, or else said on stderr not to be.
    pub(crate) fn take(&self, agent: &str, selection: &Selection) -> Option<Remembered> {
        let mut held = self.lock();
        let taken = held.agents.entry(agent.to_owned()).or_default().take(selection);
        if !taken && held.last.as_deref() == Some(agent) {
            return None;
        }
        held.last = Some(agent.to_owned());
        let bytes = serde_json::to_vec(&*held).expect("what is remembered is JSON");
        if let Err(error) = crate::store::replace(&self.path, &bytes) {
            eprintln!("nullcoded: the choices remembered for new threads cannot be kept: {error}");
        }
        held.agents.get(agent).cloned()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Held> {
        self.held.lock().expect("what is remembered is consistent")
    }
}

/// The permission mode new threads start in where their project names none, kept in a file of its own.
pub(crate) struct DefaultMode {
    path: PathBuf,
    mode: Mutex<RuntimeMode>,
}

/// What the file of the default mode holds.
#[derive(Default, Serialize, Deserialize)]
struct ModeFile {
    #[serde(default)]
    mode: RuntimeMode,
}

impl DefaultMode {
    /// The mode the file at `path` holds, or Full access, T3 Code's first default, if it is not there or cannot be
    /// read, which stderr then says.
    pub(crate) fn open(path: PathBuf) -> Self {
        let ModeFile { mode } = read(&path, "the permission mode for new threads").unwrap_or_default();
        Self { path, mode: Mutex::new(mode) }
    }

    pub(crate) fn get(&self) -> RuntimeMode {
        *self.mode.lock().expect("the default mode is consistent")
    }

    /// Takes `mode` as the default, and says whether that changed it. A file that cannot keep it is said on stderr,
    /// and the daemon holds it until it stops.
    pub(crate) fn set(&self, mode: RuntimeMode) -> bool {
        let mut held = self.mode.lock().expect("the default mode is consistent");
        if *held == mode {
            return false;
        }
        *held = mode;
        let bytes = serde_json::to_vec(&ModeFile { mode }).expect("the default mode is JSON");
        if let Err(error) = crate::store::replace(&self.path, &bytes) {
            eprintln!("nullcoded: the permission mode for new threads cannot be kept: {error}");
        }
        true
    }
}

/// What the JSON file at `path`, holding `what`, holds, or `None` if it is not there or cannot be read, which stderr
/// then says.
fn read<T: DeserializeOwned>(path: &Path, what: &str) -> Option<T> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .inspect_err(|_| eprintln!("nullcoded: cannot read {what}, which the daemon takes as unset"))
            .ok(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            eprintln!("nullcoded: cannot read {what}, which the daemon takes as unset: {error}");
            None
        }
    }
}

/// Who writes the text Null Code has written for the user, as the user chose, kept in one file of the state directory,
/// as T3 Code keeps its text generation model among its server's settings; T3 Code's own choice until the user makes
/// one.
pub(crate) struct Writing {
    path: PathBuf,
    writer: Mutex<Writer>,
}

impl Writing {
    /// Who the file at `path` says writes, or T3 Code's choice if it is not there or cannot be read, which stderr then
    /// says, and which the next choice replaces.
    pub(crate) fn open(path: PathBuf) -> Self {
        let writer = read(&path, "who writes text for the user").unwrap_or_default();
        Self { path, writer: Mutex::new(writer) }
    }

    pub(crate) fn get(&self) -> Writer {
        self.lock().clone()
    }

    /// Takes `writer` as who writes from now on, and says whether that changes who does, once it is on disk, or else
    /// said on stderr not to be.
    pub(crate) fn set(&self, writer: Writer) -> bool {
        let mut held = self.lock();
        if *held == writer {
            return false;
        }
        let bytes = serde_json::to_vec(&writer).expect("who writes is JSON");
        if let Err(error) = crate::store::replace(&self.path, &bytes) {
            eprintln!("nullcoded: who writes text for the user cannot be kept: {error}");
        }
        *held = writer;
        true
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Writer> {
        self.writer.lock().expect("who writes is consistent")
    }
}
