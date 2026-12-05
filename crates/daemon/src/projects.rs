//! What a later daemon adds to a project's record, this version passes over, and a member this one lacks it reads as
//! not said.

use crate::git::Git;
use crate::store::{Worktree, replace};
use crate::thread::{ListChange, ListSender};
use lithium_protocol::{Defaults, Project, ProjectAction, ProjectId};
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

/// A daemon refuses a file of another version, which it would misread.
const VERSION: u32 = 1;

pub(crate) struct Projects {
    path: PathBuf,
    held: Mutex<ProjectsFile>,
    list: ListSender,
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
    pub(crate) fn open(path: PathBuf, list: ListSender) -> io::Result<Self> {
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
        Ok(Self { path, held: Mutex::new(held), list })
    }

    /// `then` is called while no project can change, so that each change is either in the projects returned or told
    /// after them.
    pub(crate) fn listed<T>(&self, then: impl FnOnce() -> T) -> (Vec<Project>, T) {
        let held = self.lock();
        let projects = held.projects.clone();
        (projects, then())
    }

    pub(crate) fn get(&self, id: ProjectId) -> Option<Project> {
        self.lock().projects.iter().find(|project| project.id == id).cloned()
    }

    /// Each of `folders` must be absolute, with its links resolved. The file keeps a new project before it is told of,
    /// and where it cannot, none is made.
    pub(crate) fn of_folders<'a>(&self, folders: impl IntoIterator<Item = &'a str>) -> io::Result<Vec<Project>> {
        self.titled(folders.into_iter().map(|folder| (folder, title_of(folder))))
    }

    pub(crate) fn of_folder_titled(&self, folder: &str, title: &str) -> io::Result<Project> {
        self.titled([(folder, title.to_owned())]).map(|mut found| found.remove(0))
    }

    fn titled<'a>(&self, folders: impl IntoIterator<Item = (&'a str, String)>) -> io::Result<Vec<Project>> {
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
                };
                next += 1;
                made.push(project.clone());
                project
            });
            found.push(project);
        }
        if made.is_empty() {
            return Ok(found);
        }
        let before = (held.next, held.projects.len());
        held.next = next;
        held.projects.extend(made.iter().cloned());
        if let Err(error) = self.write(&held) {
            held.next = before.0;
            held.projects.truncate(before.1);
            return Err(error);
        }
        for project in made {
            let _ = self.list.send(ListChange::Project(project));
        }
        Ok(found)
    }

    pub(crate) fn rename(&self, id: ProjectId, title: &str) -> Result<Project, String> {
        let title = title.trim();
        if title.is_empty() {
            return Err("a project's name cannot be empty".to_owned());
        }
        let mut held = self.lock();
        let Some(at) = held.projects.iter().position(|project| project.id == id) else {
            return Err(no_such_project(id));
        };
        let was = std::mem::replace(&mut held.projects[at].title, title.to_owned());
        if let Err(error) = self.write(&held) {
            held.projects[at].title = was;
            return Err(format!("the daemon cannot keep the new name: {error}"));
        }
        let project = held.projects[at].clone();
        let _ = self.list.send(ListChange::Project(project.clone()));
        Ok(project)
    }

    pub(crate) fn set_defaults(&self, id: ProjectId, defaults: Defaults) -> Result<Project, String> {
        let mut held = self.lock();
        let Some(at) = held.projects.iter().position(|project| project.id == id) else {
            return Err(no_such_project(id));
        };
        let was = std::mem::replace(&mut held.projects[at].defaults, defaults);
        if let Err(error) = self.write(&held) {
            held.projects[at].defaults = was;
            return Err(format!("the daemon cannot keep the project's defaults: {error}"));
        }
        let project = held.projects[at].clone();
        let _ = self.list.send(ListChange::Project(project.clone()));
        Ok(project)
    }

    /// Two actions of one id would leave the user no way to tell the daemon which is meant.
    pub(crate) fn set_actions(&self, id: ProjectId, actions: Vec<ProjectAction>) -> Result<Project, String> {
        let ids: std::collections::HashSet<&str> = actions.iter().map(|action| action.id.as_str()).collect();
        if ids.len() != actions.len() {
            return Err("two of the project's actions have one id".to_owned());
        }
        if actions.iter().any(|action| action.command.trim().is_empty()) {
            return Err("an action's command cannot be empty".to_owned());
        }
        let mut held = self.lock();
        let Some(at) = held.projects.iter().position(|project| project.id == id) else {
            return Err(no_such_project(id));
        };
        let was = std::mem::replace(&mut held.projects[at].actions, actions);
        if let Err(error) = self.write(&held) {
            held.projects[at].actions = was;
            return Err(format!("the daemon cannot keep the project's actions: {error}"));
        }
        let project = held.projects[at].clone();
        let _ = self.list.send(ListChange::Project(project.clone()));
        Ok(project)
    }

    /// A file that cannot keep it now keeps it with the next change that it can.
    pub(crate) fn touch(&self, id: ProjectId) {
        let mut held = self.lock();
        let Some(project) = held.projects.iter_mut().find(|project| project.id == id) else { return };
        project.active = Some(now().max(project.active.unwrap_or(0)));
        let project = project.clone();
        let _ = self.write(&held);
        let _ = self.list.send(ListChange::Project(project));
    }

    pub(crate) fn remove(&self, id: ProjectId) -> Result<(), String> {
        let mut held = self.lock();
        let Some(at) = held.projects.iter().position(|project| project.id == id) else {
            return Err(no_such_project(id));
        };
        let project = held.projects.remove(at);
        if let Err(error) = self.write(&held) {
            held.projects.insert(at, project);
            return Err(format!("the daemon cannot keep the project's removal: {error}"));
        }
        let _ = self.list.send(ListChange::ProjectGone(id));
        Ok(())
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
    use tokio::sync::broadcast;

    #[test]
    fn a_file_kept_before_projects_had_times_loads_and_keeps_their_activity_from_then() {
        let directory = TestDirectory::new();
        let path = directory.beside("projects.json");
        let earlier = r#"{"version":1,"next":3,"projects":[{"id":2,"title":"site","folder":"/srv/site"}]}"#;
        std::fs::write(&path, earlier).unwrap();
        let (list, _) = broadcast::channel(4);

        let projects = Projects::open(path.clone(), list.clone()).unwrap();
        let loaded = projects.get(ProjectId(2)).unwrap();
        projects.touch(ProjectId(2));
        let reopened = Projects::open(path, list).unwrap().get(ProjectId(2)).unwrap();

        assert_eq!((loaded.title.as_str(), loaded.added, loaded.active), ("site", None, None));
        assert!(reopened.active.is_some_and(|active| active > 0), "{reopened:?}");
    }
}
