//! `interface.json` in the state directory holds which columns show, as [`lithium_client::columns::kept`] keeps them
//! for every app, and in `panes` the panes of each thread that has companions, as [`lithium_client::panes::kept`]
//! keeps them for every app. `last_threads` stores one start ID per project visited, like the keys in `panes`. It also
//! holds the preferences every app on the machine keeps, and the project the user last sent a message in, which
//! [`Kept`] reads and writes. A file that is missing, cannot be read, or is not that shape means none of those. The
//! interface reads it on launch and rereads the grouping and update scope when Settings opens. It checks the scope
//! again before a startup lookup.
//! A write changes one key, or one thread's panes, and keeps every other as it was, including keys the interface does
//! not know, so that of two interfaces each writes what it last changed.

use lithium_client::columns::kept::Shown;
use lithium_client::data::Channel;
use lithium_client::data::SendId;
use lithium_client::home::LastProject;
use lithium_client::keys::Column;
use lithium_client::listing::{self, By};
use lithium_client::local::edit_interface;
use lithium_client::panes::kept::Layouts;
use lithium_client::panes::{Panes, StoredChild};
use lithium_client::settings::{Kept, Scope};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

const FILE: &str = "interface.json";

/// Whatever else is in it is written back as it was.
#[derive(Default, Serialize, Deserialize)]
struct InterfaceFile {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    last_threads: Vec<SendId>,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

impl InterfaceFile {
    fn read(state: &Path) -> Self {
        let text = std::fs::read_to_string(state.join(FILE)).ok();
        text.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
    }
}

pub struct Interface {
    kept: InterfaceFile,
    columns: Shown,
    layouts: Layouts,
    preferences: Kept,
    state: Option<PathBuf>,
}

impl Interface {
    pub fn in_state(state: &Path) -> Self {
        Self {
            kept: InterfaceFile::read(state),
            columns: Shown::in_state(state),
            layouts: Layouts::in_state(state),
            preferences: Kept::in_state(state),
            state: Some(state.to_owned()),
        }
    }

    /// For where no state directory can be named.
    pub fn kept_nowhere() -> Self {
        Self {
            kept: InterfaceFile::default(),
            columns: Shown::kept_nowhere(),
            layouts: Layouts::kept_nowhere(),
            preferences: Kept::kept_nowhere(),
            state: None,
        }
    }

    pub fn initialize(&mut self) -> std::io::Result<()> {
        self.preferences.initialize()
    }

    pub fn set_setup(&mut self, step: Option<lithium_client::welcome::Setup>) {
        if let Err(error) = self.preferences.set_setup(step) {
            eprintln!("Cannot save setup progress: {error}");
        }
    }

    pub fn state(&self) -> Option<&Path> {
        self.state.as_deref()
    }

    /// The user's choice, which holds only where the terminal has room for the column.
    pub fn shows(&self, column: Column) -> bool {
        self.columns.shows(column)
    }

    pub fn toggle(&mut self, column: Column) -> bool {
        self.columns.toggle(column)
    }

    /// The preferences every app on the machine keeps.
    pub fn kept(&self) -> &Kept {
        &self.preferences
    }

    pub fn lists_every_project(&self) -> bool {
        self.preferences.lists_every_project()
    }

    pub fn list_every_project(&mut self, every: bool) {
        self.preferences.list_every_project(every);
    }

    /// What the list puts its threads under.
    pub fn threads_by(&self) -> By {
        self.preferences.threads_by()
    }

    pub fn list_threads_by(&mut self, by: By) {
        self.preferences.list_threads_by(by);
    }

    pub fn refresh_settings(&mut self) -> Option<By> {
        let before = self.threads_by();
        self.preferences.refresh_local_settings();
        (before != self.threads_by()).then_some(self.threads_by())
    }

    pub fn shows_loaded_skills(&self) -> bool {
        self.preferences.shows_loaded_skills()
    }

    pub fn show_loaded_skills(&mut self, show: bool) {
        self.preferences.show_loaded_skills(show);
    }

    pub fn update_channel(&self) -> Channel {
        self.preferences.update_channel()
    }

    pub fn startup_check(&self) -> Scope {
        self.preferences.startup_check()
    }

    pub fn refresh_startup_check(&mut self) -> Scope {
        self.preferences.refresh_startup_check()
    }

    pub fn set_startup_check(&mut self, scope: Scope) -> bool {
        self.preferences.set_startup_check(scope)
    }

    pub fn keeps_readable(&self) -> bool {
        self.preferences.keeps_readable()
    }

    pub fn keep_readable(&mut self, readable: bool) {
        self.preferences.keep_readable(readable);
    }

    /// A child's pane names the child by the number of its task.
    pub fn panes(&self, thread: SendId) -> Option<Panes<StoredChild>> {
        self.layouts.panes(thread)
    }

    /// `None` keeps none for the thread.
    pub fn keep_panes(&mut self, thread: SendId, panes: Option<&Panes<StoredChild>>) {
        self.layouts.keep(thread, panes);
    }

    /// Most recently visited last, so a late machine listing cannot take precedence.
    pub fn last_threads(&self) -> &[SendId] {
        &self.kept.last_threads
    }

    pub fn remember(&mut self, starts: &[SendId], current: Option<SendId>) {
        if listing::remember(&mut self.kept.last_threads, starts, current) {
            self.write(|file| _ = listing::remember(&mut file.last_threads, starts, current));
        }
    }

    pub fn last_project(&self) -> Option<&LastProject> {
        self.preferences.last_project()
    }

    pub fn use_project(&mut self, project: LastProject) {
        self.preferences.use_project(project);
    }

    fn write(&self, change: impl FnOnce(&mut InterfaceFile)) -> bool {
        let Some(state) = &self.state else { return false };
        edit_interface(state, change).is_ok()
    }
}
