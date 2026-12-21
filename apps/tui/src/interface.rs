//! `interface.json` in the state directory holds `threads_column` and `details_column`, in `every_project` whether the
//! list shows a folder for each project, in `loaded_skills` whether details list skills (on by default),
//! in `update_channel` the local release choice (Stable by default),
//! in `check_updates_on_startup` whether opening this interface checks the group (off by default),
//! in `readable_line_length` whether a thread keeps to the lane, in `panes` the panes of each thread that has
//! companions, under the identifier of the start that made it, and in `last_project` the project the user last sent a
//! message in. `last_threads` stores one start ID per project visited, like the keys in `panes`.
//! A missing column key means its column shows, a missing `every_project` means only projects with active
//! threads are listed, and a missing `readable_line_length` means a thread keeps to the lane. A file that is missing,
//! cannot be read, or is not that shape means all of those, and that no thread has panes and no project was used. A
//! thread's panes that cannot be read are taken as none, and so is a last project. The interface reads it on launch
//! and rechecks permission when Settings opens and before a startup lookup. A write changes one key, or one
//! thread's panes, and keeps every other as it was, including keys the interface does not know, so that of two
//! interfaces each writes what it last changed.

use crate::panes::{Panes, StoredChild};
use lithium_client::data::Channel;
use lithium_client::data::SendId;
use lithium_client::keys::Column;
use lithium_client::local::edit_interface;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

const FILE: &str = "interface.json";

/// Whatever else is in it is written back as it was.
#[derive(Serialize, Deserialize)]
struct InterfaceFile {
    #[serde(default = "on")]
    threads_column: bool,
    #[serde(default = "on")]
    details_column: bool,
    #[serde(default)]
    every_project: bool,
    #[serde(default = "on")]
    loaded_skills: bool,
    #[serde(default)]
    update_channel: Channel,
    #[serde(default)]
    check_updates_on_startup: bool,
    #[serde(default = "on")]
    readable_line_length: bool,
    #[serde(default, deserialize_with = "threads", skip_serializing_if = "Map::is_empty")]
    panes: Map<String, Value>,
    #[serde(default, deserialize_with = "last_project", skip_serializing_if = "Option::is_none")]
    last_project: Option<LastProject>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    last_threads: Vec<SendId>,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

fn on() -> bool {
    true
}

/// So that panes it cannot read cost none of the rest.
fn threads<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Map<String, Value>, D::Error> {
    match Value::deserialize(deserializer)? {
        Value::Object(threads) => Ok(threads),
        _ => Ok(Map::new()),
    }
}

/// `machine` is this machine's daemon's name for a member of its group, and `None` is this machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastProject {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    pub folder: String,
}

/// So that one it cannot read costs none of the rest.
fn last_project<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<LastProject>, D::Error> {
    Ok(serde_json::from_value(Value::deserialize(deserializer)?).ok())
}

impl Default for InterfaceFile {
    fn default() -> Self {
        Self {
            threads_column: true,
            details_column: true,
            every_project: false,
            loaded_skills: true,
            update_channel: Channel::Stable,
            check_updates_on_startup: false,
            readable_line_length: true,
            panes: Map::new(),
            last_project: None,
            last_threads: Vec::new(),
            rest: Map::new(),
        }
    }
}

impl InterfaceFile {
    fn read(state: &Path) -> Self {
        let text = std::fs::read_to_string(state.join(FILE)).ok();
        text.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
    }

    fn shows(&self, column: Column) -> bool {
        match column {
            Column::Threads => self.threads_column,
            Column::Details => self.details_column,
        }
    }

    fn set(&mut self, column: Column, shows: bool) {
        match column {
            Column::Threads => self.threads_column = shows,
            Column::Details => self.details_column = shows,
        }
    }

    fn set_panes(&mut self, thread: &str, panes: Option<&Value>) {
        match panes {
            Some(panes) => self.panes.insert(thread.to_owned(), panes.clone()),
            None => self.panes.remove(thread),
        };
    }
}

pub struct Interface {
    kept: InterfaceFile,
    state: Option<PathBuf>,
}

impl Interface {
    pub fn in_state(state: &Path) -> Self {
        Self { kept: InterfaceFile::read(state), state: Some(state.to_owned()) }
    }

    /// For where no state directory can be named.
    pub fn kept_nowhere() -> Self {
        Self { kept: InterfaceFile::default(), state: None }
    }

    /// Initialize the ordinary preferences once, even when the user skips setup without changing a setting.
    pub fn initialize(&self) -> std::io::Result<bool> {
        let Some(state) = &self.state else { return Ok(false) };
        if state.join(FILE).try_exists()? {
            return Ok(false);
        }
        edit_interface(state, |_: &mut InterfaceFile| {})?;
        Ok(true)
    }

    pub fn state(&self) -> Option<&Path> {
        self.state.as_deref()
    }

    /// The user's choice, which holds only where the terminal has room for the column.
    pub fn shows(&self, column: Column) -> bool {
        self.kept.shows(column)
    }

    pub fn toggle(&mut self, column: Column) -> bool {
        let shows = !self.kept.shows(column);
        self.kept.set(column, shows);
        self.write(|kept| kept.set(column, shows));
        shows
    }

    pub fn lists_every_project(&self) -> bool {
        self.kept.every_project
    }

    pub fn list_every_project(&mut self, every: bool) {
        self.kept.every_project = every;
        self.write(|kept| kept.every_project = every);
    }

    pub fn shows_loaded_skills(&self) -> bool {
        self.kept.loaded_skills
    }

    pub fn show_loaded_skills(&mut self, show: bool) {
        self.kept.loaded_skills = show;
        self.write(|kept| kept.loaded_skills = show);
    }

    pub fn update_channel(&self) -> Channel {
        self.kept.update_channel
    }

    pub fn checks_updates_on_startup(&self) -> bool {
        self.kept.check_updates_on_startup
    }

    pub fn refresh_startup_checks(&mut self) -> bool {
        self.kept.check_updates_on_startup =
            self.state.as_deref().is_some_and(|state| InterfaceFile::read(state).check_updates_on_startup);
        self.kept.check_updates_on_startup
    }

    pub fn toggle_startup_checks(&mut self) -> bool {
        let enabled = !self.kept.check_updates_on_startup;
        if !self.write(|kept| kept.check_updates_on_startup = enabled) {
            return false;
        }
        self.kept.check_updates_on_startup = enabled;
        true
    }

    pub fn keeps_readable(&self) -> bool {
        self.kept.readable_line_length
    }

    pub fn keep_readable(&mut self, readable: bool) {
        self.kept.readable_line_length = readable;
        self.write(|kept| kept.readable_line_length = readable);
    }

    /// A child's pane names the child by the number of its task.
    pub fn panes(&self, thread: SendId) -> Option<Panes<StoredChild>> {
        serde_json::from_value(self.kept.panes.get(&thread.to_string())?.clone()).ok()
    }

    /// `None` keeps none for the thread.
    pub fn keep_panes(&mut self, thread: SendId, panes: Option<&Panes<StoredChild>>) {
        let (thread, panes) = (thread.to_string(), panes.and_then(|panes| serde_json::to_value(panes).ok()));
        if self.kept.panes.get(&thread) != panes.as_ref() {
            self.kept.set_panes(&thread, panes.as_ref());
            self.write(|kept| kept.set_panes(&thread, panes.as_ref()));
        }
    }

    /// Most recently visited last, so a late machine listing cannot take precedence.
    pub fn last_threads(&self) -> &[SendId] {
        &self.kept.last_threads
    }

    pub fn remember(&mut self, starts: &[SendId], current: Option<SendId>) {
        let change = |file: &mut InterfaceFile| {
            file.last_threads.retain(|id| !starts.contains(id));
            file.last_threads.extend(current);
        };
        if current.is_none() && !self.kept.last_threads.iter().any(|id| starts.contains(id)) {
            return;
        }
        change(&mut self.kept);
        self.write(change);
    }

    pub fn last_project(&self) -> Option<&LastProject> {
        self.kept.last_project.as_ref()
    }

    pub fn use_project(&mut self, project: LastProject) {
        if self.kept.last_project.as_ref() != Some(&project) {
            self.kept.last_project = Some(project.clone());
            self.write(|kept| kept.last_project = Some(project));
        }
    }

    fn write(&self, change: impl FnOnce(&mut InterfaceFile)) -> bool {
        let Some(state) = &self.state else { return false };
        edit_interface(state, change).is_ok()
    }
}
