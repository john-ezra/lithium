//! The daemon's connection to Linear, as T3 Code's issue tracker of that name: the user's personal API key, which a
//! client gives the daemon once Linear has said whom it signs in as, and the teams each project's issues come from,
//! kept together in `linear.json` in the state directory, a file only the user can read, written whole beside itself
//! and renamed into place:
//!
//! ```text
//! {"format":"nullcode-linear","version":1,"key":"lin_api_…","projects":[{"project":3,"teams":["ENG","OPS"]}]}
//! ```
//!
//! The key leaves the daemon only for Linear's API, in each call's `authorization` header, and never reaches a client,
//! the log, a thread's file, or what an agent is told. Forgetting the key forgets the projects' teams with it, as
//! T3 Code unbinds every project of an account it disconnects, so the file goes. Linear is reached only when a client
//! or an agent asks something of it, never by the daemon itself.

mod api;
mod asked;
pub(crate) mod issues;

pub(crate) use asked::answer;

pub(crate) use api::{Api, Reason, Refusal};

use nullcode_protocol::{Binding, LinearStatus, ProjectId, Team};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// Where Linear's API is, unless the daemon is told otherwise.
pub const ENDPOINT: &str = "https://api.linear.app/graphql";

const FORMAT: &str = "nullcode-linear";
const VERSION: u32 = 1;

/// The longest key the daemon takes, as T3 Code bounds a credential.
const LONGEST_KEY: usize = 4_096;

/// Linear, reached at `endpoint` with the key kept at `file`.
pub(crate) struct Linear {
    file: PathBuf,
    endpoint: String,
    agent: ureq::Agent,
    /// Held while the file is read to be changed and written, so that no change is lost to another made meanwhile.
    writing: Mutex<()>,
}

/// What the file holds.
#[derive(Clone, Serialize, Deserialize)]
struct Kept {
    format: String,
    version: u32,
    key: String,
    projects: Vec<Binding>,
}

/// The key, and the teams each project's issues come from, as a call is made with them.
pub(crate) struct Connected {
    pub key: String,
    pub bindings: Vec<Binding>,
}

impl Connected {
    /// The teams the issues of `project` come from, the first being where a new one is filed.
    pub(crate) fn teams_of(&self, project: ProjectId) -> &[String] {
        self.bindings.iter().find(|binding| binding.project == project).map_or(&[], |binding| &binding.teams)
    }
}

impl Linear {
    pub(crate) fn new(file: PathBuf, endpoint: String) -> Self {
        // A refusal is read for what Linear says in it, which a status taken for an error would hide. A redirect is
        // not followed, since it could name another host, and so is answered as the status it is, a failed call.
        let config = ureq::Agent::config_builder().http_status_as_error(false).max_redirects(0).build();
        Self { file, endpoint, agent: ureq::Agent::new_with_config(config), writing: Mutex::new(()) }
    }

    fn read(&self) -> Result<Option<Kept>, String> {
        let unreadable = || "The stored credential could not be read.".to_owned();
        let bytes = match std::fs::read(&self.file) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(unreadable()),
            Ok(bytes) => bytes,
        };
        let kept: Kept = serde_json::from_slice(&bytes).map_err(|_| unreadable())?;
        (kept.format == FORMAT && kept.version == VERSION).then_some(Some(kept)).ok_or_else(unreadable)
    }

    fn write(&self, kept: Option<&Kept>) -> Result<(), String> {
        let written = match kept {
            Some(kept) => crate::store::replace(&self.file, &nullcode_protocol::encode(kept)),
            None => match std::fs::remove_file(&self.file) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                removed => removed,
            },
        };
        written.map_err(|_| "The credential could not be stored.".to_owned())
    }

    /// The key and the projects' teams, or why there is no key to call Linear with.
    pub(crate) fn connected(&self) -> Result<Connected, Refusal> {
        match self.read() {
            Ok(Some(kept)) => Ok(Connected { key: kept.key, bindings: kept.projects }),
            Ok(None) => Err(Refusal { reason: Reason::Unauthenticated, detail: "Linear is not connected.".to_owned() }),
            Err(detail) => Err(Refusal::failed(detail)),
        }
    }

    /// Linear's API, signed with `key`.
    pub(crate) fn api<'a>(&'a self, key: &'a str) -> Api<'a> {
        Api { agent: &self.agent, endpoint: &self.endpoint, key }
    }

    /// Runs `call`, which blocks on Linear, off the runtime's threads.
    pub(crate) async fn run<T: Send + 'static>(
        self: &Arc<Self>,
        call: impl FnOnce(&Linear) -> T + Send + 'static,
    ) -> Result<T, String> {
        let linear = self.clone();
        tokio::task::spawn_blocking(move || call(&linear))
            .await
            .map_err(|_| "the daemon failed in asking Linear".to_owned())
    }

    /// How the connection stands, asking Linear who the key is.
    pub(crate) fn status(&self) -> LinearStatus {
        let kept = match self.read() {
            Ok(Some(kept)) => kept,
            Ok(None) => return LinearStatus::default(),
            Err(detail) => return LinearStatus { connected: true, detail: Some(detail), ..LinearStatus::default() },
        };
        let mut status = match self.api(&kept.key).viewer() {
            Ok(viewer) => probed(&viewer),
            Err(refusal) => LinearStatus { connected: true, detail: Some(refusal.detail), ..LinearStatus::default() },
        };
        status.bindings = kept.projects;
        status
    }

    /// Keeps `key` in place of any kept before, once Linear has said whom it signs in as, keeping the projects'
    /// teams. The error says why not, for the user.
    pub(crate) fn connect(&self, key: &str) -> Result<LinearStatus, String> {
        let key = key.trim();
        if key.is_empty() || key.chars().count() > LONGEST_KEY {
            return Err("A personal API key is needed.".to_owned());
        }
        // Linear is asked before the file is held, so that a slow answer holds up no other change.
        let mut status = probed(&self.api(key).viewer().map_err(|refusal| refusal.detail)?);
        let _writing = self.writing.lock().expect("the file's writer is consistent");
        let projects = self.read().ok().flatten().map(|kept| kept.projects).unwrap_or_default();
        let kept = Kept { format: FORMAT.to_owned(), version: VERSION, key: key.to_owned(), projects };
        self.write(Some(&kept))?;
        status.bindings = kept.projects;
        Ok(status)
    }

    /// Forgets the key, and the projects' teams with it.
    pub(crate) fn disconnect(&self) -> Result<LinearStatus, String> {
        let _writing = self.writing.lock().expect("the file's writer is consistent");
        self.write(None)?;
        Ok(LinearStatus::default())
    }

    /// Has the issues of `project` come from `teams`, or from none. The error says why not, for the user.
    pub(crate) fn bind(&self, project: ProjectId, teams: Vec<String>) -> Result<(), String> {
        let _writing = self.writing.lock().expect("the file's writer is consistent");
        let Some(mut kept) = self.read()? else { return Err("Linear is not connected.".to_owned()) };
        let mut keys: Vec<String> = Vec::new();
        for team in teams.iter().map(|team| team.trim().to_uppercase()).filter(|team| !team.is_empty()) {
            if !keys.contains(&team) {
                keys.push(team);
            }
        }
        kept.projects.retain(|binding| binding.project != project);
        if !keys.is_empty() {
            kept.projects.push(Binding { project, teams: keys });
            kept.projects.sort_by_key(|binding| binding.project);
        }
        self.write(Some(&kept)).map_err(|_| "The project binding could not be saved.".to_owned())
    }
}

/// The connection as Linear's answer about the key, `viewer`, says it stands.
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
