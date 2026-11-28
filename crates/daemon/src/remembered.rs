//! What the daemon remembers of the user's choices on each agent, for new threads to start on, kept in one file of the
//! state directory, as T3 Code keeps its remembered model and options for new threads in its client's storage. It is
//! kept by agent alone: T3 Code's remembered choice is no project's, and a project's own default model is a setting of
//! the project's, which would go on the project's record.

use nullcode_protocol::{Remembered, Selection};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

pub(crate) struct Remembering {
    path: PathBuf,
    remembered: Mutex<BTreeMap<String, Remembered>>,
}

impl Remembering {
    /// What the file at `path` remembers, or nothing if it is not there. A file that cannot be read is said on
    /// stderr and taken as remembering nothing, and the next choice sent replaces it.
    pub(crate) fn open(path: PathBuf) -> Self {
        let remembered = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|_| {
                eprintln!("nullcoded: the choices remembered for new threads cannot be read, and are forgotten");
                BTreeMap::new()
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(error) => {
                eprintln!(
                    "nullcoded: the choices remembered for new threads cannot be read, and are forgotten: {error}"
                );
                BTreeMap::new()
            }
        };
        Self { path, remembered: Mutex::new(remembered) }
    }

    /// Everything remembered, by the agent's name.
    pub(crate) fn all(&self) -> BTreeMap<String, Remembered> {
        self.lock().clone()
    }

    /// Takes `selection` as what the user last sent on the agent named `agent`, and gives what is now remembered of
    /// the agent if that changed it, once it is on disk, or else said on stderr not to be.
    pub(crate) fn take(&self, agent: &str, selection: &Selection) -> Option<Remembered> {
        let mut remembered = self.lock();
        if !remembered.entry(agent.to_owned()).or_default().take(selection) {
            return None;
        }
        let bytes = serde_json::to_vec(&*remembered).expect("what is remembered is JSON");
        if let Err(error) = crate::store::replace(&self.path, &bytes) {
            eprintln!("nullcoded: the choices remembered for new threads cannot be kept: {error}");
        }
        remembered.get(agent).cloned()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Remembered>> {
        self.remembered.lock().expect("what is remembered is consistent")
    }
}
