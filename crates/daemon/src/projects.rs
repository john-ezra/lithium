//! The folders this daemon keeps, each with the record of a project: its name, its defaults, and its actions. A folder
//! is listed as a project, or as a checkout, which shows and takes nothing of that record. Every folder of a worker is
//! a checkout, and on any other machine each one the user made so, which its record says. The record stays in the file
//! all the while, so a folder listed as a project again has what it had.
//!
//! What a later daemon adds to a project's record, this version passes over, and a member this one lacks it reads as
//! not said.

use crate::git::Git;
use crate::machines::Standing;
use crate::store::{Worktree, replace};
use crate::thread::{ListChange, ListSender};
use lithium_protocol::machines::MachineKind;
use lithium_protocol::request::CarriedProject;
use lithium_protocol::{Defaults, Project, ProjectAction, ProjectId, ProjectRepository};
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::watch;

/// A daemon refuses a file of another version, which it would misread.
const VERSION: u32 = 1;

pub(crate) struct Projects {
    path: PathBuf,
    held: Mutex<ProjectsFile>,
    list: ListSender,
    /// This machine's kind, as it stands: a worker has no projects, so every folder of one is a checkout.
    standing: watch::Receiver<Standing>,
}

#[derive(Default, Serialize, Deserialize)]
struct ProjectsFile {
    version: u32,
    /// The id the next project takes, above every project's there has been, so that a client holding a removed one's
    /// id never acts on another by it.
    next: u64,
    /// In increasing order of id.
    projects: Vec<Project>,
}

impl Projects {
    /// A file that is there but cannot be read is left as it is, since writing over it would lose every project it
    /// holds.
    pub(crate) fn open(path: PathBuf, list: ListSender, standing: watch::Receiver<Standing>) -> io::Result<Self> {
        let held = match std::fs::read(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                ProjectsFile { version: VERSION, next: 1, ..ProjectsFile::default() }
            }
            Err(error) => return Err(error),
            Ok(bytes) => {
                let unreadable = |why: String| {
                    io::Error::new(io::ErrorKind::InvalidData, format!("projects.json cannot be read: {why}"))
                };
                let held: ProjectsFile =
                    serde_json::from_slice(&bytes).map_err(|error| unreadable(error.to_string()))?;
                if held.version != VERSION {
                    let why =
                        format!("it is of version {}, and this lithiumd reads only version {VERSION}", held.version);
                    return Err(unreadable(why));
                }
                held
            }
        };
        Ok(Self { path, held: Mutex::new(held), list, standing })
    }

    fn of_a_worker(&self) -> bool {
        self.standing.borrow().kind == MachineKind::Worker
    }

    /// Whether the folder is a checkout: any of a worker's, and else one the user made so.
    fn is_checkout(&self, kept: &Project) -> bool {
        kept.checkout || self.of_a_worker()
    }

    /// As it is listed and acted on: a checkout shows nothing of the record its folder is kept with.
    fn listed_as(&self, kept: &Project) -> Project {
        if !self.is_checkout(kept) {
            return kept.clone();
        }
        Project {
            id: kept.id,
            title: title_of(&kept.folder),
            folder: kept.folder.clone(),
            added: kept.added,
            active: kept.active,
            defaults: Defaults::default(),
            actions: Vec::new(),
            checkout: true,
        }
    }

    /// Where the project is in `held`, or why nothing of it can be set: `what` names what was to be.
    fn settable(&self, held: &ProjectsFile, id: ProjectId, what: &str) -> Result<usize, String> {
        let at = held.projects.iter().position(|project| project.id == id).ok_or_else(|| no_such_project(id))?;
        if self.is_checkout(&held.projects[at]) {
            return Err(format!(
                "{} is a checkout on this machine, which keeps nothing of its project: {what} is set on the \
                 project's home, the machine that keeps the project",
                held.projects[at].folder
            ));
        }
        Ok(at)
    }

    /// Each folder listed anew, as this machine has come to be a worker or stopped being one.
    pub(crate) fn relist(&self) {
        let held = self.lock();
        for kept in &held.projects {
            self.list.send(ListChange::Project(self.listed_as(kept)));
        }
    }

    /// `then` is called while no project can change, so that each change is either in the projects returned or told
    /// after them.
    pub(crate) fn listed<T>(&self, then: impl FnOnce() -> T) -> (Vec<Project>, T) {
        let held = self.lock();
        let projects = held.projects.iter().map(|kept| self.listed_as(kept)).collect();
        (projects, then())
    }

    pub(crate) fn get(&self, id: ProjectId) -> Option<Project> {
        let held = self.lock();
        held.projects.iter().find(|project| project.id == id).map(|kept| self.listed_as(kept))
    }

    /// Each of `folders` must be absolute, with its links resolved. The file keeps a new project before it is told of,
    /// and where it cannot, none is made. With the list's number that holds them all.
    pub(crate) fn of_folders<'a>(&self, folders: impl IntoIterator<Item = &'a str>) -> io::Result<(Vec<Project>, u64)> {
        self.titled(folders.into_iter().map(|folder| (folder, title_of(folder))))
    }

    pub(crate) fn of_folder_titled(&self, folder: &str, title: &str) -> io::Result<(Project, u64)> {
        self.titled([(folder, title.to_owned())]).map(|(mut found, listed)| (found.remove(0), listed))
    }

    fn titled<'a>(&self, folders: impl IntoIterator<Item = (&'a str, String)>) -> io::Result<(Vec<Project>, u64)> {
        let mut held = self.lock();
        let (mut found, mut made) = (Vec::new(), Vec::new());
        let mut next = held.next;
        for (folder, title) in folders {
            let had = held.projects.iter().chain(&made).find(|project| project.folder == folder).cloned();
            let project = had.unwrap_or_else(|| {
                let (folder, added) = (folder.to_owned(), Some(now()));
                let project = Project {
                    id: ProjectId(next),
                    title,
                    folder,
                    added,
                    active: None,
                    defaults: Defaults::default(),
                    actions: Vec::new(),
                    checkout: false,
                };
                next += 1;
                made.push(project.clone());
                project
            });
            found.push(self.listed_as(&project));
        }
        if made.is_empty() {
            return Ok((found, self.list.count()));
        }
        let before = (held.next, held.projects.len());
        held.next = next;
        held.projects.extend(made.iter().cloned());
        if let Err(error) = self.write(&held) {
            held.next = before.0;
            held.projects.truncate(before.1);
            return Err(error);
        }
        let listed = made.iter().map(|project| self.list.send(ListChange::Project(self.listed_as(project)))).max();
        Ok((found, listed.expect("a project was made")))
    }

    /// Made, with those above it, where it is not there. `~` names the home directory.
    pub(crate) async fn add(self: &Arc<Self>, folder: String) -> Result<(ProjectId, u64), String> {
        self.off("adding the project", move |projects| {
            let folder = made_folder(&folder)?;
            let found = projects.of_folders([folder.as_str()]);
            found
                .map(|(found, listed)| (found[0].id, listed))
                .map_err(|error| format!("the daemon cannot keep the project: {error}"))
        })
        .await
    }

    /// The list's number of the change.
    pub(crate) async fn rename(self: &Arc<Self>, id: ProjectId, title: String) -> Result<u64, String> {
        self.off("renaming the project", move |projects| {
            let title = title.trim();
            if title.is_empty() {
                return Err("a project's name cannot be empty".to_owned());
            }
            let mut held = projects.lock();
            let at = projects.settable(&held, id, "a project's name")?;
            let was = std::mem::replace(&mut held.projects[at].title, title.to_owned());
            if let Err(error) = projects.write(&held) {
                held.projects[at].title = was;
                return Err(format!("the daemon cannot keep the new name: {error}"));
            }
            Ok(projects.list.send(ListChange::Project(held.projects[at].clone())))
        })
        .await
    }

    pub(crate) async fn set_defaults(self: &Arc<Self>, id: ProjectId, defaults: Defaults) -> Result<u64, String> {
        self.off("setting the project's defaults", move |projects| {
            let mut held = projects.lock();
            let at = projects.settable(&held, id, "what a project's new threads start on")?;
            let was = std::mem::replace(&mut held.projects[at].defaults, defaults);
            if let Err(error) = projects.write(&held) {
                held.projects[at].defaults = was;
                return Err(format!("the daemon cannot keep the project's defaults: {error}"));
            }
            Ok(projects.list.send(ListChange::Project(held.projects[at].clone())))
        })
        .await
    }

    pub(crate) async fn set_actions(
        self: &Arc<Self>,
        id: ProjectId,
        actions: Vec<ProjectAction>,
    ) -> Result<u64, String> {
        self.off("setting the project's actions", move |projects| {
            kept_as_actions(&actions)?;
            let mut held = projects.lock();
            let at = projects.settable(&held, id, "a project's actions")?;
            let was = std::mem::replace(&mut held.projects[at].actions, actions);
            if let Err(error) = projects.write(&held) {
                held.projects[at].actions = was;
                return Err(format!("the daemon cannot keep the project's actions: {error}"));
            }
            Ok(projects.list.send(ListChange::Project(held.projects[at].clone())))
        })
        .await
    }

    /// The folder is a project, whatever it was, and with `carried` its record is what a home moved here brings. A
    /// worker's stays a checkout, so that the home's settings are never handed to a machine that would not show them.
    pub(crate) async fn make_home(
        self: &Arc<Self>,
        id: ProjectId,
        carried: Option<CarriedProject>,
    ) -> Result<u64, String> {
        self.off("keeping the project", move |projects| {
            if let Some(carried) = &carried {
                if carried.title.trim().is_empty() {
                    return Err("a project's name cannot be empty".to_owned());
                }
                kept_as_actions(&carried.actions)?;
            }
            let mut held = projects.lock();
            let at = held.projects.iter().position(|project| project.id == id).ok_or_else(|| no_such_project(id))?;
            if projects.of_a_worker() {
                return Err(format!(
                    "this machine is a worker, which keeps no projects, so {} stays a checkout",
                    held.projects[at].folder
                ));
            }
            let was = held.projects[at].clone();
            let kept = &mut held.projects[at];
            kept.checkout = false;
            if let Some(CarriedProject { title, defaults, actions }) = carried {
                (kept.title, kept.defaults, kept.actions) = (title.trim().to_owned(), defaults, actions);
            }
            if let Err(error) = projects.write(&held) {
                held.projects[at] = was;
                return Err(format!("the daemon cannot keep the project: {error}"));
            }
            Ok(projects.list.send(ListChange::Project(held.projects[at].clone())))
        })
        .await
    }

    /// The folder is a checkout from here on, with its record kept as it is.
    pub(crate) async fn make_checkout(self: &Arc<Self>, id: ProjectId) -> Result<u64, String> {
        self.off("keeping the checkout", move |projects| {
            let mut held = projects.lock();
            let at = held.projects.iter().position(|project| project.id == id).ok_or_else(|| no_such_project(id))?;
            let was = std::mem::replace(&mut held.projects[at].checkout, true);
            if let Err(error) = projects.write(&held) {
                held.projects[at].checkout = was;
                return Err(format!("the daemon cannot keep the folder as a checkout: {error}"));
            }
            Ok(projects.list.send(ListChange::Project(projects.listed_as(&held.projects[at]))))
        })
        .await
    }

    /// The repository on GitHub of each project's folder, where it has one.
    pub(crate) fn repositories(&self, git: &Git) -> impl Future<Output = Vec<ProjectRepository>> + Send + 'static {
        let (projects, ()) = self.listed(|| ());
        let git = git.clone();
        async move {
            let mut repositories = Vec::with_capacity(projects.len());
            for project in projects {
                let repository = git.repository(Path::new(&project.folder)).await;
                repositories.push(ProjectRepository { project: project.id, repository });
            }
            repositories
        }
    }

    /// A file that cannot keep it now keeps it with the next change that it can.
    /// The list's number of the change, unless there is no such project.
    pub(crate) fn touch(&self, id: ProjectId) -> Option<u64> {
        let mut held = self.lock();
        let at = held.projects.iter().position(|project| project.id == id)?;
        let kept = &mut held.projects[at];
        kept.active = Some(now().max(kept.active.unwrap_or(0)));
        let _ = self.write(&held);
        Some(self.list.send(ListChange::Project(self.listed_as(&held.projects[at]))))
    }

    pub(crate) async fn remove(self: &Arc<Self>, id: ProjectId) -> Result<u64, String> {
        self.off("removing the project", move |projects| {
            let mut held = projects.lock();
            let Some(at) = held.projects.iter().position(|project| project.id == id) else {
                return Err(no_such_project(id));
            };
            let project = held.projects.remove(at);
            if let Err(error) = projects.write(&held) {
                held.projects.insert(at, project);
                return Err(format!("the daemon cannot keep the project's removal: {error}"));
            }
            Ok(projects.list.send(ListChange::ProjectGone(id)))
        })
        .await
    }

    /// Off the runtime's threads, since a change writes the file before it returns. `doing` names it, should it fail.
    async fn off<T: Send + 'static>(
        self: &Arc<Self>,
        doing: &str,
        change: impl FnOnce(&Self) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let projects = self.clone();
        let done = tokio::task::spawn_blocking(move || change(&projects)).await;
        done.unwrap_or_else(|_| Err(format!("the daemon failed in {doing}")))
    }

    fn write(&self, held: &ProjectsFile) -> io::Result<()> {
        let mut bytes = serde_json::to_vec(held).map_err(io::Error::other)?;
        bytes.push(b'\n');
        replace(&self.path, &bytes)
    }

    fn lock(&self) -> MutexGuard<'_, ProjectsFile> {
        // Nothing panics while the lock is held, so it is never poisoned.
        self.held.lock().expect("the projects are consistent")
    }
}

/// Milliseconds since the Unix epoch.
pub(crate) fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
}

pub(crate) fn no_such_project(id: ProjectId) -> String {
    format!("this daemon has no project {}", id.0)
}

/// Made, with those above it, if it is not there. `~` names the home directory.
fn made_folder(typed: &str) -> Result<String, String> {
    let typed = typed.trim();
    let home = || std::env::var("HOME").ok().filter(|home| !home.is_empty());
    let path = match typed.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            let home = home().ok_or("the daemon does not know its home directory, which ~ names")?;
            format!("{home}{rest}")
        }
        _ => typed.to_owned(),
    };
    if !Path::new(&path).is_absolute() {
        return Err(format!("the folder \"{typed}\" is not an absolute path"));
    }
    if std::fs::symlink_metadata(&path).is_err_and(|error| error.kind() == io::ErrorKind::NotFound) {
        std::fs::create_dir_all(&path).map_err(|error| format!("cannot make the folder {path}: {error}"))?;
    }
    resolve_folder(&path)
}

/// So that a thread names its folder the same way however a client reached it.
pub(crate) fn resolve_folder(folder: &str) -> Result<String, String> {
    let path = Path::new(folder);
    if !path.is_absolute() {
        return Err(format!("the folder \"{folder}\" is not an absolute path"));
    }
    let resolved = std::fs::canonicalize(path).map_err(|error| format!("cannot open the folder {folder}: {error}"))?;
    if !resolved.is_dir() {
        return Err(format!("{folder} is not a folder"));
    }
    resolved.into_os_string().into_string().map_err(|_| format!("the folder {folder} has a name that is not UTF-8"))
}

/// Two actions of one id would leave the user no way to tell the daemon which is meant.
fn kept_as_actions(actions: &[ProjectAction]) -> Result<(), String> {
    let ids: std::collections::HashSet<&str> = actions.iter().map(|action| action.id.as_str()).collect();
    if ids.len() != actions.len() {
        return Err("two of the project's actions have one id".to_owned());
    }
    if actions.iter().any(|action| action.command.trim().is_empty()) {
        return Err("an action's command cannot be empty".to_owned());
    }
    Ok(())
}

fn title_of(folder: &str) -> String {
    folder.rsplit('/').find(|name| !name.is_empty()).unwrap_or(folder).to_owned()
}

/// Only for a thread kept before projects were. A repository whose records name no top, as a bare one's, gives the
/// thread's own folder.
pub(crate) fn home_of(folder: &str, worktree: Option<&Worktree>, git: &Git) -> String {
    let Some(worktree) = worktree else { return folder.to_owned() };
    let repository = Path::new(&worktree.repository);
    let top = match repository.parent() {
        Some(top) if repository.file_name().is_some_and(|name| name == ".git") => Some(top.to_owned()),
        _ => git.recorded_top(repository),
    };
    let below = Path::new(folder).strip_prefix(&worktree.path).ok();
    let Some(home) = top.zip(below).map(|(top, below)| top.join(below)) else { return folder.to_owned() };
    let home = std::fs::canonicalize(&home).unwrap_or(home);
    home.into_os_string().into_string().unwrap_or_else(|_| folder.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::TestDirectory;

    #[test]
    fn a_file_kept_before_projects_had_times_loads_and_keeps_their_activity_from_then() {
        let directory = TestDirectory::new();
        let path = directory.beside("projects.json");
        let earlier = r#"{"version":1,"next":3,"projects":[{"id":2,"title":"site","folder":"/srv/site"}]}"#;
        std::fs::write(&path, earlier).unwrap();
        let list = ListSender::new(4);

        let standing = watch::channel(Standing::default()).1;
        let projects = Projects::open(path.clone(), list.clone(), standing.clone()).unwrap();
        let loaded = projects.get(ProjectId(2)).unwrap();
        projects.touch(ProjectId(2));
        let reopened = Projects::open(path, list, standing).unwrap().get(ProjectId(2)).unwrap();

        assert_eq!((loaded.title.as_str(), loaded.added, loaded.active), ("site", None, None));
        assert!(reopened.active.is_some_and(|active| active > 0), "{reopened:?}");
    }
}
