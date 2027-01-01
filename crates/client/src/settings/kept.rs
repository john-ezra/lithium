//! The preferences an app keeps on this machine, in Lithium's state directory, so that every app on the machine reads
//! the same: in `interface.json`, `every_project` whether the list shows a folder for each project, `loaded_skills`
//! whether details list skills (on by default), `readable_line_length` whether a thread keeps to the lane (on by
//! default), `update_channel` the release channel this machine's daemon chose (Stable by default),
//! `check_updates_on_startup` whether to include the group when checking this machine for updates. Older apps use
//! `startup_update_check: "machine"` to distinguish this machine alone from Off. `last_project` is the
//! project the user last sent a message in, which an unreadable one leaves as none. `threads_by` is what the list puts
//! its threads under, `project` or `status`, written only once it is `status`, and one it cannot read means `project`.
//! `setup` is present only while first-run setup is unfinished. In `tool-calls`, as
//! one word, which tool calls a conversation shows. A key that is missing, or a file that is missing, cannot be read,
//! or is not that shape, means its default. A write changes one key and keeps every other as it was, including keys
//! this does not know, which an app keeps there of its own.
//!
//! The local file is the standalone choice and the startup value until the daemon lists group preferences, which are
//! then in force: [`in_force`].

use crate::data::Values;
use crate::data::{Channel, Profile, ToolCalls};
use crate::files::write_whole;
use crate::home::LastProject;
use crate::listing::By;
use crate::local::edit_interface;
use crate::settings::Scope;
use crate::welcome::Setup;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};

const INTERFACE: &str = "interface.json";
const TOOL_CALLS: &str = "tool-calls";

/// Whatever else is in it is written back as it was.
#[derive(Clone, Serialize, Deserialize)]
struct KeptFile {
    #[serde(default)]
    every_project: bool,
    #[serde(default = "on")]
    loaded_skills: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    update_channel: Option<Channel>,
    #[serde(default)]
    check_updates_on_startup: bool,
    #[serde(default, deserialize_with = "startup_check", skip_serializing_if = "Option::is_none")]
    startup_update_check: Option<Scope>,
    #[serde(default = "on")]
    readable_line_length: bool,
    #[serde(default, deserialize_with = "last_project", skip_serializing_if = "Option::is_none")]
    last_project: Option<LastProject>,
    #[serde(default, deserialize_with = "threads_by", skip_serializing_if = "by_project")]
    threads_by: By,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    setup: Option<Setup>,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

fn on() -> bool {
    true
}

/// As [`last_project`].
fn startup_check<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Scope>, D::Error> {
    Ok(serde_json::from_value(Value::deserialize(deserializer)?).ok())
}

/// So that one it cannot read costs none of the rest.
fn last_project<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<LastProject>, D::Error> {
    Ok(serde_json::from_value(Value::deserialize(deserializer)?).ok())
}

/// As [`last_project`].
fn threads_by<'de, D: Deserializer<'de>>(deserializer: D) -> Result<By, D::Error> {
    Ok(serde_json::from_value(Value::deserialize(deserializer)?).unwrap_or_default())
}

fn by_project(by: &By) -> bool {
    *by == By::Project
}

impl Default for KeptFile {
    fn default() -> Self {
        Self {
            every_project: false,
            loaded_skills: true,
            update_channel: None,
            check_updates_on_startup: false,
            startup_update_check: None,
            readable_line_length: true,
            last_project: None,
            threads_by: By::Project,
            setup: None,
            rest: Map::new(),
        }
    }
}

impl KeptFile {
    fn read(state: &Path) -> Self {
        let text = std::fs::read_to_string(state.join(INTERFACE)).ok();
        text.and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
    }
}

/// The preferences kept in `interface.json`, as read when made, with each change written as it is made.
pub struct Kept {
    kept: KeptFile,
    state: Option<PathBuf>,
}

impl Kept {
    pub fn in_state(state: &Path) -> Self {
        Self { kept: KeptFile::read(state), state: Some(state.to_owned()) }
    }

    /// For where no state directory can be named.
    pub fn kept_nowhere() -> Self {
        Self { kept: KeptFile::default(), state: None }
    }

    /// Only a new installation starts setup. Existing files without a step predate guided setup or have finished it.
    pub fn initialize(&mut self) -> std::io::Result<()> {
        let Some(state) = &self.state else { return Ok(()) };
        if state.join(INTERFACE).try_exists()? {
            self.read_again();
            return Ok(());
        }
        self.set_setup(Some(Setup::Welcome))
    }

    pub fn setup(&self) -> Option<Setup> {
        self.kept.setup.clone()
    }

    pub fn permissions_due(&self) -> bool {
        self.kept.setup.is_some()
    }

    pub fn set_setup(&mut self, setup: Option<Setup>) -> std::io::Result<()> {
        if self.kept.setup == setup {
            return Ok(());
        }
        self.kept.setup = setup.clone();
        let Some(state) = &self.state else { return Ok(()) };
        edit_interface(state, |file: &mut KeptFile| file.setup = setup)
    }

    /// Read again, as another app on the machine may have changed it.
    pub fn read_again(&mut self) {
        if let Some(state) = &self.state {
            self.kept = KeptFile::read(state);
        }
    }

    /// Refresh the local choices shown in Settings without replacing preferences supplied by the group.
    pub fn refresh_local_settings(&mut self) {
        if let Some(state) = &self.state {
            let saved = KeptFile::read(state);
            self.kept.threads_by = saved.threads_by;
            self.kept.check_updates_on_startup = saved.check_updates_on_startup;
        }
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

    pub fn keeps_readable(&self) -> bool {
        self.kept.readable_line_length
    }

    pub fn keep_readable(&mut self, readable: bool) {
        self.kept.readable_line_length = readable;
        self.write(|kept| kept.readable_line_length = readable);
    }

    /// Written by this machine's daemon as it chooses a channel.
    pub fn update_channel(&self) -> Channel {
        self.kept.update_channel.unwrap_or_default()
    }

    /// A missing preference and the old Off both check only this machine.
    pub fn startup_check(&self) -> Scope {
        if self.kept.check_updates_on_startup { Scope::Group } else { Scope::Machine }
    }

    /// Reads the choice again, as another app may have changed it.
    pub fn refresh_startup_check(&mut self) -> Scope {
        if let Some(state) = &self.state {
            self.kept.check_updates_on_startup = KeptFile::read(state).check_updates_on_startup;
        }
        self.startup_check()
    }

    /// Whether it was written; a choice not written is left as it was.
    pub fn set_startup_check(&mut self, scope: Scope) -> bool {
        let change = |kept: &mut KeptFile| {
            kept.check_updates_on_startup = scope == Scope::Group;
            kept.startup_update_check = (scope == Scope::Machine).then_some(scope);
        };
        let written = self.write(change);
        if written {
            change(&mut self.kept);
        }
        written
    }

    /// The project the user last sent a message in, from which home places a new thread.
    pub fn last_project(&self) -> Option<&LastProject> {
        self.kept.last_project.as_ref()
    }

    pub fn use_project(&mut self, project: LastProject) {
        if self.kept.last_project.as_ref() != Some(&project) {
            self.kept.last_project = Some(project.clone());
            self.write(|kept| kept.last_project = Some(project));
        }
    }

    /// What the list puts its threads under.
    pub fn threads_by(&self) -> By {
        self.kept.threads_by
    }

    /// If saving fails, the choice lasts until the app reads its settings again.
    pub fn list_threads_by(&mut self, by: By) {
        self.kept.threads_by = by;
        self.write(|kept| kept.threads_by = by);
    }

    fn write(&self, change: impl FnOnce(&mut KeptFile)) -> bool {
        let Some(state) = &self.state else { return false };
        edit_interface(state, change).is_ok()
    }
}

/// Which tool calls a conversation shows, kept as one word in `tool-calls`.
pub struct StoredToolCalls {
    chosen: ToolCalls,
    state: Option<PathBuf>,
}

impl StoredToolCalls {
    pub fn in_state(state: &Path) -> Self {
        let word = std::fs::read_to_string(state.join(TOOL_CALLS)).unwrap_or_default();
        let chosen = ToolCalls::ALL.into_iter().find(|chosen| chosen.word() == word.trim()).unwrap_or_default();
        Self { chosen, state: Some(state.to_owned()) }
    }

    pub fn kept_nowhere() -> Self {
        Self { chosen: ToolCalls::ShowAll, state: None }
    }

    pub fn chosen(&self) -> ToolCalls {
        self.chosen
    }

    pub fn choose(&mut self, chosen: ToolCalls) {
        self.chosen = chosen;
        if let Some(state) = &self.state {
            let incoming = state.join(format!(".incoming-{TOOL_CALLS}-{}", std::process::id()));
            // A choice the disk will not take is still in force until the app ends.
            if write_whole(state, &incoming, &state.join(TOOL_CALLS), chosen.word()).is_err() {
                let _ = std::fs::remove_file(&incoming);
            }
        }
    }
}

/// Whether a page keeps its conversation and what is under it to a readable line, rather than running them across the
/// whole pane: as the thread width in force says, and always on a new thread's page, whose words sit in the lane.
pub fn keeps_lane(readable: bool, new_thread: bool) -> bool {
    readable || new_thread
}

/// The value in force of each shared preference: this machine's override, else the preset it follows, else the group's
/// default, where the daemon lists the group's preferences, and else what this machine keeps.
pub fn in_force(group: Option<&Profile>, kept: &Kept, tool_calls: &StoredToolCalls) -> Values {
    let here = Values {
        tool_calls: Some(tool_calls.chosen()),
        loaded_skills: Some(kept.shows_loaded_skills()),
        readable_line_length: Some(kept.keeps_readable()),
        every_project: Some(kept.lists_every_project()),
    };
    group.map_or(here, |profile| profile.effective().over(here))
}
